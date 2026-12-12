//! `AppModel` — the main-thread state of the app and the shell's behaviour (`RootView.swift`
//! `MainShellView`, `AppRouter`, `ToastCenter`, `AITaskRegistry` glue, git auto-sync). Screens owned by other
//! slices are reached through [`ports`]; every blocking operation (vault ops, git, session cleanup) runs on
//! a worker and hops back with [`ModelId::hop`].

pub mod git_sync;
pub mod ports;
pub mod router;
pub mod toasts;
pub mod tree;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use kit_ui::prelude::*;
use sage_ai::TaskEvent;
use sage_core::chat_model::ChatContext;
use sage_core::keys;
use sage_core::localization::{self, AppLanguage, Key, t};
use sage_core::settings::{self, Settings};
use sage_core::sidebar_prefs::SidebarSort;
use sage_core::tasks::{AITaskKey, AITaskPhase, AITaskRegistry, AITaskRoute};
use sage_core::theme::ThemeState;
use sage_design::motion::SageMotion;
use sage_design::tokens::{SageTheme, ThemePalette};
use sage_design::toast::ToastKind;
use sage_vault::search::recents;
use sage_vault::{NodeKind, RelPath, TreeSnapshot, VaultEvent};

pub use self::ports::{ChatPort, ChatTurn, EditorPort, Screens};
pub use self::router::{AppView, Router, SettingsTab, chat_is_vault_level, chat_key};
use self::toasts::{ToastCenter, ToastRoute};
use self::tree::Flat;
use crate::services::{Services, VaultBinding};

/// Sidebar width (`@AppStorage("sage.sidebarWidth")`, `ResizeHandle` clamp 200–380).
pub const SIDEBAR_MIN: f64 = 200.0;
pub const SIDEBAR_MAX: f64 = 380.0;
/// macOS `Menu { Button }` fires twice per click: creations within this window are dropped.
pub const CREATE_DEBOUNCE: f64 = 0.8;

thread_local! {
    static MODELS: RefCell<Vec<(u64, Weak<AppModel>)>> = const { RefCell::new(Vec::new()) };
    static NEXT_MODEL: Cell<u64> = const { Cell::new(1) };
}

/// `Send` handle of an [`AppModel`] for worker threads: hop back to main with [`ModelId::hop`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelId(u64);

impl ModelId {
    /// The live model (main thread only).
    pub fn get(self) -> Option<Rc<AppModel>> {
        MODELS.with(|m| m.borrow().iter().find(|(id, _)| *id == self.0).and_then(|(_, w)| w.upgrade()))
    }

    /// Runs `f` on the main thread with the model, if it still exists.
    pub fn hop(self, f: impl FnOnce(&Rc<AppModel>) + Send + 'static) {
        kit_platform::main_thread::run_on_main(move || {
            if let Some(m) = self.get() {
                f(&m);
            }
        });
    }
}

/// Model options that differ between the app and tests.
#[derive(Clone, Debug)]
pub struct ModelOptions {
    /// Dev flavor: git auto-sync forced off (ARCHITECTURE §4).
    pub git_forced_off: bool,
    /// System appearance is dark (auto theme).
    pub system_dark: bool,
    /// Where deletions go (tests: a temp dir, never the user's Trash).
    pub trash: sage_vault::TrashPolicy,
}

impl ModelOptions {
    pub fn system() -> ModelOptions {
        ModelOptions {
            git_forced_off: kit_platform::identity::get().is_dev,
            system_dark: kit_ui::appkit::app::system_color_scheme() == ColorScheme::Dark,
            trash: sage_vault::TrashPolicy::System,
        }
    }
}

/// A delete waiting for the user's confirmation (`pendingFileDelete` / `pendingFolderDelete`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteRequest {
    pub paths: Vec<RelPath>,
    pub folder: bool,
    /// «name» of the alert message.
    pub name: String,
}

/// Where the user is (chat scope chip, agent workspace).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub cwd: RelPath,
    pub current_note: Option<RelPath>,
    pub selection: Option<String>,
}

/// Sidebar footer / tray status line («model · running locally / DeepSeek cloud»).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineStatus {
    pub model: String,
    pub cloud: bool,
}

/// Sidebar tree UI state (`SidebarView` `@State`s that outlive a row).
pub struct SidebarState {
    pub expanded: State<HashSet<RelPath>>,
    pub sort: State<SidebarSort>,
    pub renaming: State<Option<RelPath>>,
    /// Multi-selection (`multiSel`), insertion order.
    pub multi: State<Vec<RelPath>>,
    pub cursor: State<Option<RelPath>>,
    pub focused: State<bool>,
    pub width: State<f64>,
    pub(crate) engine_menu: State<bool>,
    /// Holds the native sidebar until its slide completes. A subsequent
    /// toggle drops the old completion, including midway through the slide.
    pub(crate) slide: RefCell<Option<Timer>>,
    /// Row to scroll into the centre (path, nonce).
    pub scroll_request: State<Option<(RelPath, u64)>>,
    expanded_rev: Cell<u64>,
    flat: RefCell<Option<Flat>>,
}

/// Hooks the app installs (native UI that tests never show).
#[derive(Clone, Default)]
pub struct Hooks {
    /// Presents the delete confirmation (`.alert`); tests confirm through [`AppModel::confirm_delete`].
    pub delete_alert: Option<Rc<dyn Fn(&DeleteRequest)>>,
    /// `NSOpenPanel` folder picker.
    pub pick_folder: Option<Rc<dyn Fn() -> Option<PathBuf>>>,
    /// UI language changed (main menu rebuild).
    pub language_changed: Option<Rc<dyn Fn()>>,
    /// Theme changed (window appearance).
    pub theme_changed: Option<Rc<dyn Fn()>>,
    /// Activate the app + show the main window (deep link, tray actions).
    pub activate: Option<Rc<dyn Fn()>>,
}

#[derive(Default)]
struct GitDriver {
    in_flight: Cell<bool>,
    last_sync: Cell<Option<Instant>>,
    periodic: RefCell<Option<Timer>>,
    debounce: RefCell<Option<Timer>>,
}

pub struct AppModel {
    id: ModelId,
    me: Weak<AppModel>,
    options: ModelOptions,
    pub services: Services,
    pub router: Router,
    pub onboarded: State<bool>,
    /// Canonical root of the open vault.
    pub vault_root: State<Option<PathBuf>>,
    pub tree: State<Arc<TreeSnapshot>>,
    binding: RefCell<Option<(VaultBinding, sage_vault::Subscription)>>,
    pub sidebar: SidebarState,
    pub pending_delete: State<Option<DeleteRequest>>,
    pub toasts: ToastCenter,
    pub tasks: State<AITaskRegistry>,
    pub theme: State<ThemeState>,
    pub language: State<AppLanguage>,
    pub engine_status: State<EngineStatus>,
    /// Main window is in full screen (sidebar top spacer 6 pt instead of 28).
    pub fullscreen: State<bool>,
    system_dark: Cell<bool>,
    git: GitDriver,
    editor: RefCell<Option<Rc<dyn EditorPort>>>,
    chat: RefCell<Option<Rc<dyn ChatPort>>>,
    pub screens: RefCell<Screens>,
    pub hooks: RefCell<Hooks>,
    pub updater: RefCell<Option<kit_updater::UpdaterService>>,
    pub whats_new: State<Option<kit_updater::WhatsNew>>,
    /// A preview from Settings has no updater side effects. Keep a real
    /// announcement that arrives during the preview pending underneath.
    pub replaying_showcase: State<bool>,
    /// Deep link to a note outside the current vault: opened after the switch (`pendingExternalOpen`).
    pending_external: RefCell<Option<PathBuf>>,
    last_create: Cell<Option<Instant>>,
    /// Sources of renames/moves in flight (the root = an agent move, source unknown until it lands):
    /// [`AppModel::sync_tree`] keeps state that points into them until the op re-points it (the open
    /// note never closes, PLAN §11).
    moving: RefCell<Vec<RelPath>>,
    selection_text: RefCell<Option<String>>,
    scroll_nonce: Cell<u64>,
    keep: RefCell<Vec<Box<dyn Any>>>,
}

impl AppModel {
    /// Main thread. Reads the persisted shell prefs; call [`AppModel::start`] to bind the vault and services.
    pub fn new(services: Services, options: ModelOptions) -> Rc<AppModel> {
        let id = ModelId(NEXT_MODEL.with(|n| n.replace(n.get() + 1)));
        let s = Settings;
        let system_dark = options.system_dark;
        let model = Rc::new_cyclic(|me| AppModel {
            id,
            me: me.clone(),
            options,
            services,
            router: Router::default(),
            onboarded: State::new(s.onboarded()),
            vault_root: State::new(None),
            tree: State::new(Arc::new(TreeSnapshot::empty(0, ""))),
            binding: RefCell::new(None),
            sidebar: SidebarState {
                expanded: State::new(HashSet::new()),
                sort: State::new(s.sidebar_sort()),
                renaming: State::new(None),
                multi: State::new(Vec::new()),
                cursor: State::new(None),
                focused: State::new(false),
                width: State::new(s.sidebar_width().clamp(SIDEBAR_MIN, SIDEBAR_MAX)),
                engine_menu: State::new(false),
                slide: RefCell::new(None),
                scroll_request: State::new(None),
                expanded_rev: Cell::new(0),
                flat: RefCell::new(None),
            },
            pending_delete: State::new(None),
            toasts: ToastCenter::default(),
            tasks: State::new(AITaskRegistry::new()),
            theme: State::new(ThemeState::load()),
            language: State::new(s.language()),
            engine_status: State::new(EngineStatus::default()),
            fullscreen: State::new(false),
            system_dark: Cell::new(system_dark),
            git: GitDriver::default(),
            editor: RefCell::new(None),
            chat: RefCell::new(None),
            screens: RefCell::new(Screens::default()),
            hooks: RefCell::new(Hooks::default()),
            updater: RefCell::new(None),
            whats_new: State::new(None),
            replaying_showcase: State::new(false),
            pending_external: RefCell::new(None),
            last_create: Cell::new(None),
            moving: RefCell::new(Vec::new()),
            selection_text: RefCell::new(None),
            scroll_nonce: Cell::new(0),
            keep: RefCell::new(Vec::new()),
        });
        MODELS.with(|m| {
            let mut m = m.borrow_mut();
            m.retain(|(_, w)| w.strong_count() > 0);
            m.push((id.0, Rc::downgrade(&model)));
        });
        localization::set_language(model.language.get());
        model.apply_theme();
        model
    }

    pub fn id(&self) -> ModelId {
        self.id
    }

    pub fn install_editor(&self, e: Rc<dyn EditorPort>) {
        *self.editor.borrow_mut() = Some(e);
    }

    pub fn install_chat(&self, c: Rc<dyn ChatPort>) {
        *self.chat.borrow_mut() = Some(c);
    }

    pub fn editor(&self) -> Option<Rc<dyn EditorPort>> {
        self.editor.borrow().clone()
    }

    pub fn chat(&self) -> Option<Rc<dyn ChatPort>> {
        self.chat.borrow().clone()
    }

    /// Keeps `v` (subscriptions, timers) alive as long as the model.
    pub fn retain(&self, v: impl Any) {
        self.keep.borrow_mut().push(Box::new(v));
    }

    /// Binds the stored vault, subscribes to settings / agent tasks / engine changes.
    pub fn start(&self) {
        self.subscribe_settings();
        self.subscribe_services();
        self.bind_vault(Settings.resolve_vault());
    }

    // MARK: - settings & services subscriptions

    fn subscribe_settings(&self) {
        let id = self.id;
        let watch = |key: &'static str, f: fn(&Rc<AppModel>)| {
            settings::subscribe(key, Arc::new(move || id.hop(move |m| f(m))))
        };
        let subs = vec![
            watch(keys::THEME_MODE, |m| m.reload_theme()),
            watch(keys::THEME_ACCENT, |m| m.reload_theme()),
            watch(keys::LANGUAGE, |m| m.reload_language()),
            watch(keys::SIDEBAR_SORT, |m| m.sidebar.sort.set_if_changed(Settings.sidebar_sort())),
            watch(keys::GEN_SPELL, |m| {
                if let Some(e) = m.editor() {
                    e.set_spellcheck(Settings.spellcheck());
                }
            }),
            watch(keys::GIT_AUTOSYNC, |m| m.restart_git_timer()),
            watch(keys::GIT_FREQ, |m| m.restart_git_timer()),
            watch(keys::GIT_REMOTE, |m| m.restart_git_timer()),
            watch(keys::VAULT_PATH, |m| {
                let root = Settings.resolve_vault();
                if m.canonical(root.as_deref()) != m.vault_root.get() {
                    m.bind_vault(root);
                }
            }),
            watch(keys::ONBOARDED, |m| m.onboarded.set_if_changed(Settings.onboarded())),
        ];
        self.retain(subs);
    }

    fn subscribe_services(&self) {
        let id = self.id;
        if let Some(agent) = &self.services.agent {
            let sub = agent.subscribe_tasks(Arc::new(move |e: &TaskEvent| {
                let e = e.clone();
                id.hop(move |m| m.on_task_event(e));
            }));
            self.retain(sub);
        }
        if let Some(engines) = &self.services.engines {
            self.engine_status.set(engine_status(&engines.snapshot()));
            let sub = engines.subscribe(Arc::new(move |snap| {
                let st = engine_status(snap);
                id.hop(move |m| m.engine_status.set_if_changed(st));
            }));
            self.retain(sub);
            if let Some(host) = &self.services.model_host {
                self.retain(crate::services::unload_local_on_switch(engines, host));
            }
        }
    }

    fn canonical(&self, p: Option<&Path>) -> Option<PathBuf> {
        let p = p?;
        // The open vault's root is canonical; compare against the stored path both raw and canonical.
        if self.binding.borrow().as_ref().is_some_and(|(b, _)| b.vault.root() == p) {
            return Some(p.to_path_buf());
        }
        std::fs::canonicalize(p).ok()
    }

    // MARK: - theme & language

    pub fn palette(&self) -> ThemePalette {
        SageTheme::palette_for(&self.theme.get(), self.system_dark.get())
    }

    fn apply_theme(&self) {
        let p = SageTheme::apply(&self.theme.get(), self.system_dark.get());
        if let Some(e) = self.editor() {
            e.set_theme(&p);
        }
        let hook = self.hooks.borrow().theme_changed.clone();
        if let Some(h) = hook {
            h();
        }
    }

    fn reload_theme(&self) {
        let st = ThemeState::load();
        if st != self.theme.get() {
            self.theme.set(st);
        }
        self.apply_theme();
    }

    /// `AppleInterfaceThemeChangedNotification` (auto mode follows the system).
    pub fn set_system_dark(&self, dark: bool) {
        if self.system_dark.replace(dark) != dark {
            self.apply_theme();
        }
    }

    /// Titlebar theme button / ⇧⌘T: dark → light → auto. The titlebar shows «🎨 Theme: X» (`with_toast`).
    pub fn cycle_theme(&self, with_toast: bool) {
        let mut st = self.theme.get();
        let mode = st.cycle();
        self.theme.set(st);
        Settings.set_theme_mode(mode);
        self.apply_theme();
        if with_toast {
            let name = match mode {
                sage_core::theme::AppTheme::Dark => t(Key::ThemeDark),
                sage_core::theme::AppTheme::Light => t(Key::ThemeLight),
                sage_core::theme::AppTheme::Auto => t(Key::ThemeAuto),
            };
            self.toasts.success("🎨", &format!("{}: {name}", t(Key::SettingsTheme)));
        }
    }

    fn reload_language(&self) {
        let l = Settings.language();
        localization::set_language(l);
        self.language.set_if_changed(l);
        invalidate();
        if let Some(e) = self.editor() {
            e.refresh_strings();
        }
        let hook = self.hooks.borrow().language_changed.clone();
        if let Some(h) = hook {
            h();
        }
    }

    // MARK: - router

    fn set_view(&self, v: AppView) {
        self.sidebar.engine_menu.set_if_changed(false);
        if self.router.view.get() == v {
            return;
        }
        self.router.view.set(v);
        if let Some(c) = self.chat() {
            c.set_visible(v == AppView::Chat);
        }
        if let Some(e) = self.editor() {
            e.set_visible(v == AppView::Editor);
        }
    }

    /// `router.go(_:)`; the chat opens (and stays mounted) on first visit, its task is marked read.
    pub fn go(&self, view: AppView) {
        if view == AppView::Chat {
            let ctx = self.router.chat_context.get();
            self.router.chat_opened.set_if_changed(true);
            if let Some(c) = self.chat() {
                c.open_for_scope(ctx.clone());
            }
            self.tasks.update(|r| r.mark_read(&AITaskKey::chat(ctx)));
        }
        self.set_view(view);
    }

    /// `router.openChat(context:)`.
    pub fn open_chat(&self, ctx: ChatContext) {
        self.router.chat_context.set_if_changed(ctx);
        self.go(AppView::Chat);
    }

    /// `router.askVault(query:)` (search «Ask Sage»): vault chat + send now; empty → just open it.
    pub fn ask_vault(&self, query: &str) {
        let q = query.trim();
        self.router.search_open.set_if_changed(false);
        self.router.chat_context.set_if_changed(ChatContext::Vault);
        self.router.chat_opened.set_if_changed(true);
        self.set_view(AppView::Chat);
        if let Some(c) = self.chat() {
            if q.is_empty() {
                c.open_for_scope(ChatContext::Vault);
            } else {
                c.ask(q.to_owned());
            }
        }
    }

    pub fn open_settings(&self, tab: SettingsTab) {
        self.router.settings_tab.set_if_changed(tab);
        self.set_view(AppView::Settings);
    }

    /// ⌘S / titlebar button. Animate only the participating surfaces, not
    /// every control and native view in the editor, transcript and sidebar.
    pub fn toggle_sidebar(&self) {
        self.sidebar.engine_menu.set_if_changed(false);
        let open = !self.router.sidebar_open.get();
        self.sidebar.slide.borrow_mut().take();
        if !kit_platform::workspace::reduce_motion() {
            let weak = self.me.clone();
            *self.sidebar.slide.borrow_mut() = Some(Timer::once(SageMotion::PANE_DURATION + 0.035, move || {
                if let Some(model) = weak.upgrade() {
                    model.sidebar.slide.borrow_mut().take();
                    if !model.router.sidebar_open.get() {
                        invalidate();
                    }
                }
            }));
        }
        self.router.sidebar_open.set(open);
    }

    pub fn open_search(&self) {
        self.sidebar.engine_menu.set_if_changed(false);
        with_animation(SageMotion::fade(), || self.router.search_open.set(true));
    }

    pub fn close_search(&self) {
        with_animation(SageMotion::fade(), || self.router.search_open.set(false));
    }

    /// ⌘J — Ask Sage inline (`go(.editor)` + `invokeInlineAI()`).
    pub fn invoke_inline_ai(&self) {
        self.go(AppView::Editor);
        if let Some(e) = self.editor() {
            e.invoke_inline_ai();
        }
    }

    /// ⌘L «Ask in chat»: the editor sends its selection (or nothing) through `on_ask_chat`.
    pub fn ask_in_chat(&self) {
        if let Some(e) = self.editor() {
            e.ask_in_chat();
        }
    }

    /// Opens a note in the editor (search result, chat link, deep link, sidebar).
    pub fn open_note(&self, p: &RelPath) {
        self.select(Some(p.clone()));
        self.go(AppView::Editor);
    }

    /// Expands the ancestors of `p`, moves the tree cursor to it and scrolls it into view.
    pub fn reveal_in_sidebar(&self, p: &RelPath) {
        self.ensure_visible(p);
        self.sidebar.cursor.set_if_changed(Some(p.clone()));
        self.request_scroll(p);
        if !self.router.sidebar_open.get() {
            self.toggle_sidebar();
        }
    }

    /// `router.selectedFile = …` with its side effects: the editor opens the note, recents, inline task
    /// read, tree cursor + ancestors (`onChange(of: selectedFileID)`).
    pub fn select(&self, p: Option<RelPath>) {
        let changed = self.router.selected.with(|s| *s != p);
        if changed {
            self.router.selected.set(p.clone());
            if let Some(e) = self.editor() {
                e.open(p.clone());
            }
        }
        let Some(p) = p else { return };
        if let Some(root) = self.vault_root.get() {
            let abs = root.join(p.as_str());
            let list = recents::push(&Settings.search_recents(), &root, &abs);
            Settings.set_search_recents(&list);
            self.tasks.update(|r| r.mark_read(&AITaskKey::inline(abs.to_string_lossy())));
        }
        self.ensure_visible(&p);
        self.sidebar.cursor.set_if_changed(Some(p.clone()));
        self.request_scroll(&p);
    }

    fn request_scroll(&self, p: &RelPath) {
        let n = self.scroll_nonce.get() + 1;
        self.scroll_nonce.set(n);
        self.sidebar.scroll_request.set(Some((p.clone(), n)));
    }

    /// The node the sidebar highlights (`sidebarHighlightID`).
    pub fn highlighted(&self) -> Option<RelPath> {
        if self.router.view.get() == AppView::Chat {
            return match self.router.chat_context.get() {
                ChatContext::File { path, .. } | ChatContext::Folder { path, .. } => self.rel_of(Path::new(&path)),
                ChatContext::Vault | ChatContext::Selection { .. } => None,
            };
        }
        self.router.selected.get()
    }

    /// Vault-relative path of an absolute path inside the open vault.
    pub fn rel_of(&self, abs: &Path) -> Option<RelPath> {
        let root = self.vault_root.get()?;
        let rest = abs.strip_prefix(&root).ok()?;
        RelPath::new(rest.to_str()?).ok()
    }

    pub fn abs_of(&self, p: &RelPath) -> Option<PathBuf> {
        Some(self.vault_root.get()?.join(p.as_str()))
    }

    /// Current location for the chat scope chip and the agent workspace.
    pub fn location(&self) -> Location {
        let current_note = self.router.selected.get();
        let cwd = match self.router.chat_context.get() {
            ChatContext::Folder { path, .. } if self.router.view.get() == AppView::Chat => self.rel_of(Path::new(&path)),
            _ => None,
        }
        .or_else(|| current_note.as_ref().and_then(RelPath::parent))
        .unwrap_or_default();
        Location { cwd, current_note, selection: self.selection_text.borrow().clone() }
    }

    /// Editor selection (`settings.currentSelection`).
    pub fn set_selection_text(&self, text: Option<String>) {
        *self.selection_text.borrow_mut() = text.filter(|s| !s.is_empty());
    }

    // MARK: - toasts

    pub fn toast_success(&self, icon: &str, text: &str) {
        self.toasts.success(icon, text);
    }

    pub fn toast_error(&self, icon: &str, text: &str) {
        self.toasts.error(icon, text);
    }

    /// Action button of the current toast.
    pub fn toast_action(&self) {
        let route = self.toasts.current_route();
        self.toasts.dismiss();
        if let Some(ToastRoute::Task(r)) = route {
            self.open_task_route(&r);
        }
    }

    // MARK: - AI tasks (AITaskRegistry glue, RootView.swift:381-440)

    /// Folds an agent task event into the registry (+ «Sage replied» toast). Agent subscription, tests, QA.
    pub fn on_task_event(&self, e: TaskEvent) {
        match e {
            TaskEvent::Started { key, label, route } => self.tasks.update(|r| r.started(&key, label, route)),
            TaskEvent::Failed(key) => self.tasks.update(|r| r.failed(&key)),
            TaskEvent::Cancelled(key) => self.tasks.update(|r| r.cancel(&key)),
            TaskEvent::Finished(key) => {
                self.tasks.update(|r| r.finished(&key));
                let entry = self.tasks.with(|r| r.entries().get(&key.raw()).cloned());
                if let Some(entry) = entry.filter(|e| e.phase == AITaskPhase::ReadyUnread) {
                    if self.is_current_target(&entry.route) {
                        self.tasks.update(|r| r.mark_read(&key));
                    } else {
                        self.toasts.show(
                            "✦",
                            t(Key::ToastAiReplied),
                            ToastKind::Success,
                            Some(entry.label.clone()),
                            Some((t(Key::AppOpen).to_owned(), ToastRoute::Task(entry.route.clone()))),
                        );
                    }
                }
                if matches!(key, AITaskKey::Chat(_)) {
                    // An answer may have changed notes (1.1.0 `.sageVaultChanged` from the tool executor).
                    self.schedule_on_change_sync();
                }
            }
        }
    }

    /// The user is looking at the task's target right now (`isCurrentTarget`).
    pub fn is_current_target(&self, route: &AITaskRoute) -> bool {
        match route {
            AITaskRoute::OpenChat(ctx) => {
                self.router.view.get() == AppView::Chat && chat_key(&self.router.chat_context.get()) == chat_key(ctx)
            }
            AITaskRoute::OpenInline { path } => {
                self.router.view.get() == AppView::Editor
                    && self.router.selected.get().and_then(|p| self.abs_of(&p)).is_some_and(|a| a == Path::new(path))
            }
            AITaskRoute::OpenUpdates | AITaskRoute::RestartUpdate => false,
        }
    }

    /// `openTaskRoute` (actionable toast / row badge).
    pub fn open_task_route(&self, route: &AITaskRoute) {
        match route {
            AITaskRoute::OpenChat(ctx) => self.open_chat(ctx.clone()),
            AITaskRoute::OpenInline { path } => {
                if let Some(p) = self.rel_of(Path::new(path)) {
                    self.open_note(&p);
                }
                self.tasks.update(|r| r.mark_read(&AITaskKey::inline(path.clone())));
            }
            AITaskRoute::OpenUpdates => self.open_settings(SettingsTab::Updates),
            AITaskRoute::RestartUpdate => {
                let up = self.updater.borrow().clone();
                if let Some(u) = up {
                    self.flush_all();
                    u.restart();
                }
            }
        }
    }

    /// Keys of a tree node's background tasks (inline + file chat for notes, folder chat for folders).
    pub fn node_task_keys(&self, p: &RelPath, is_folder: bool) -> Vec<AITaskKey> {
        let Some(abs) = self.abs_of(p) else { return Vec::new() };
        let path = abs.to_string_lossy().into_owned();
        if is_folder {
            vec![AITaskKey::chat(ChatContext::Folder { name: String::new(), file_count: 0, path })]
        } else {
            vec![AITaskKey::inline(path.clone()), AITaskKey::chat(ChatContext::File { name: String::new(), path })]
        }
    }

    /// `nodeAIPhase`: first task of the node.
    pub fn node_phase(&self, p: &RelPath, is_folder: bool) -> Option<AITaskPhase> {
        let keys = self.node_task_keys(p, is_folder);
        self.tasks.with(|r| keys.iter().find_map(|k| r.phase(k)))
    }

    /// Click on a row's task indicator (`openNodeTask`).
    pub fn open_node_task(&self, p: &RelPath, is_folder: bool) {
        let keys = self.node_task_keys(p, is_folder);
        let route = self.tasks.with(|r| keys.iter().find_map(|k| r.entries().get(&k.raw()).map(|e| e.route.clone())));
        if let Some(route) = route {
            self.open_task_route(&route);
        }
        self.tasks.update(|r| keys.iter().for_each(|k| r.mark_read(k)));
    }

    /// Sidebar ✦ on a row: chat with the file/folder context (`onAsk`).
    pub fn ask_about(&self, p: &RelPath) {
        let snap = self.tree.get();
        let (Some(id), Some(abs)) = (snap.find(p), self.abs_of(p)) else { return };
        let n = snap.node(id);
        let path = abs.to_string_lossy().into_owned();
        let ctx = match n.kind {
            NodeKind::Folder => ChatContext::Folder { name: n.name.clone(), file_count: n.recursive_notes as usize, path },
            NodeKind::Note => ChatContext::File { name: n.name.clone(), path },
        };
        self.open_chat(ctx);
    }

    // MARK: - vault

    pub fn binding(&self) -> Option<VaultBinding> {
        self.binding.borrow().as_ref().map(|(b, _)| b.clone())
    }

    /// Opens `root` as the vault (launch, settings change, deep link). `onChange(of: settings.vaultPath)`.
    pub fn bind_vault(&self, root: Option<PathBuf>) {
        if let Some(e) = self.editor() {
            e.flush_save();
        }
        // Unsubscribe first: events of the old vault must not land in the new state.
        self.binding.borrow_mut().take();
        let opened = root.as_deref().and_then(|r| match VaultBinding::open(r, self.options.trash.clone()) {
            Ok(b) => Some(b),
            Err(e) => {
                kit_platform::log::Logger::new("shell").error(&format!("vault open failed: {e}"));
                None
            }
        });
        let id = self.id;
        let new_root = opened.as_ref().map(|b| b.vault.root().to_path_buf());
        if let Some(b) = &opened {
            let sub = b.vault.subscribe(Arc::new(move |ev: &VaultEvent| {
                let ev = ev.clone();
                id.hop(move |m| m.on_vault_event(ev));
            }));
            self.tree.set(b.vault.snapshot());
            *self.binding.borrow_mut() = Some((b.clone(), sub));
        } else {
            self.tree.set(Arc::new(TreeSnapshot::empty(0, "")));
        }
        let first = self.vault_root.with(|r| r.is_none()) && self.router.selected.with(|s| s.is_none());
        self.vault_root.set(new_root.clone());
        if let Some(e) = self.editor() {
            e.set_vault(opened.as_ref().map(|b| b.vault.clone()));
            e.set_vault_has_notes(tree::vault_has_notes(&self.tree.get()));
        }
        if let Some(c) = self.chat() {
            c.set_vault(opened.as_ref().map(|b| (b.vault.clone(), b.index.clone())));
        }
        // Reset of every vault-bound piece of state (RootView.swift:188-207).
        let pending = self.pending_external.borrow_mut().take();
        self.router.search_open.set_if_changed(false);
        self.router.chat_context.set_if_changed(ChatContext::Vault);
        self.router.chat_opened.set_if_changed(false);
        self.pending_delete.set_if_changed(None);
        self.sidebar.renaming.set_if_changed(None);
        self.sidebar.multi.set_if_changed(Vec::new());
        self.sidebar.cursor.set_if_changed(None);
        self.set_expanded(HashSet::new());
        self.tasks.update(|r| r.prune(|_| false));
        if !first {
            self.toasts.dismiss();
        }
        self.git.last_sync.set(None);
        self.set_view(AppView::Editor);
        self.router.selected.set(None);
        if let Some(e) = self.editor() {
            e.open(None);
        }
        if let Some(p) = pending.and_then(|abs| self.rel_of(&abs)) {
            self.select(Some(p));
        }
        self.refresh_git_binding();
        self.restart_git_timer();
    }

    fn on_vault_event(&self, ev: VaultEvent) {
        match ev {
            VaultEvent::TreeChanged { .. } | VaultEvent::RootMissing => self.sync_tree(),
            VaultEvent::NoteChangedOnDisk(p) => {
                if let Some(e) = self.editor() {
                    e.on_external_change(&p);
                }
            }
            VaultEvent::Git(_) => {}
        }
    }

    /// Adopts the vault's newest snapshot (stale generations dropped) and re-validates dependent state
    /// (`loadTree` + `pruneDeletedContexts` + `pruneTasks`).
    pub fn sync_tree(&self) {
        let Some(b) = self.binding() else { return };
        let snap = b.vault.snapshot();
        if snap.generation <= self.tree.with(|t| t.generation) && snap.generation != 0 {
            return;
        }
        self.tree.set(snap);
        self.revalidate_tree();
    }

    /// Re-validates state that names tree paths against the current snapshot.
    fn revalidate_tree(&self) {
        let snap = self.tree.get();
        if let Some(e) = self.editor() {
            e.set_vault_has_notes(tree::vault_has_notes(&snap));
        }
        // Paths inside a rename/move in flight count as present: the op re-points them when it lands.
        let moving = self.moving.borrow().clone();
        let exists = |p: &RelPath| snap.find(p).is_some() || moving.iter().any(|m| p.starts_with(m));
        if self.router.selected.with(|s| s.as_ref().is_some_and(|p| !exists(p))) {
            self.select(None);
        }
        if let Some(c) = self.sidebar.cursor.get().filter(|c| !exists(c)) {
            let _ = c;
            self.sidebar.cursor.set(None);
        }
        self.sidebar.multi.update(|m| m.retain(|p| exists(p)));
        // Chat context of a deleted file/folder → vault chat.
        let ctx = self.router.chat_context.get();
        if let ChatContext::File { path, .. } | ChatContext::Folder { path, .. } = &ctx
            && self.rel_of(Path::new(path)).is_none_or(|p| !exists(&p))
        {
            self.router.chat_context.set(ChatContext::Vault);
            if self.router.view.get() == AppView::Chat
                && let Some(c) = self.chat()
            {
                c.open_for_scope(ChatContext::Vault);
            }
        }
        // `pruneTasks`: file/folder/inline keys of paths that no longer exist.
        if let Some(root) = self.vault_root.get() {
            self.tasks.update(|r| {
                r.prune(|raw| {
                    let Some((kind, path)) = raw.split_once(':') else { return true };
                    if !["file", "folder", "inline"].contains(&kind) {
                        return true;
                    }
                    match Path::new(path).strip_prefix(&root).ok().and_then(|r| r.to_str()).and_then(|r| RelPath::new(r).ok()) {
                        Some(rel) => exists(&rel),
                        None => false,
                    }
                })
            });
        }
        if let Some(p) = self.router.selected.get() {
            self.ensure_visible(&p);
        }
    }

    /// Runs a blocking vault operation on a worker, then `done` on main with the result.
    fn vault_op<T: Send + 'static>(
        &self,
        op: impl FnOnce(&sage_vault::Vault) -> T + Send + 'static,
        done: impl FnOnce(&Rc<AppModel>, T) + Send + 'static,
    ) {
        let Some(b) = self.binding() else { return };
        let id = self.id;
        std::thread::Builder::new()
            .name("sage-shell-op".into())
            .spawn(move || {
                let r = op(&b.vault);
                id.hop(move |m| {
                    m.sync_tree();
                    done(m, r);
                });
            })
            .expect("spawn shell op");
    }

    fn can_create(&self) -> bool {
        let now = Instant::now();
        if self.last_create.get().is_some_and(|t| now.duration_since(t).as_secs_f64() <= CREATE_DEBOUNCE) {
            return false;
        }
        self.last_create.set(Some(now));
        true
    }

    /// New note in `dir` (root when `None`): select it and start the inline rename (`createNote`/`createNoteIn`).
    pub fn create_note(&self, dir: Option<RelPath>) {
        if !self.can_create() {
            return;
        }
        let name = t(Key::AppNewNoteName).to_owned();
        let parent = dir.clone().unwrap_or_default();
        self.vault_op(
            move |v| v.create_note(&parent, &name),
            move |m, r| match r {
                Ok(p) => {
                    if let Some(d) = dir {
                        m.expand(&d);
                    }
                    m.select(Some(p.clone()));
                    m.sidebar.renaming.set(Some(p));
                }
                Err(e) => log_op("create note", &e),
            },
        );
    }

    /// New folder in `parent` (root when `None`) + inline rename (`createFolderRoot`/`createFolderIn`).
    pub fn create_folder(&self, parent: Option<RelPath>) {
        if !self.can_create() {
            return;
        }
        let name = t(Key::AppNewFolder).to_owned();
        let dir = parent.clone().unwrap_or_default();
        self.vault_op(
            move |v| v.create_folder(&dir, &name),
            move |m, r| match r {
                Ok(p) => {
                    if let Some(d) = parent {
                        m.expand(&d);
                    }
                    m.ensure_visible(&p);
                    m.request_scroll(&p);
                    m.sidebar.renaming.set(Some(p));
                }
                Err(e) => log_op("create folder", &e),
            },
        );
    }

    /// Inline rename commit (`renameItem`): flush first so unsaved text lands on the old path. The open
    /// note, tree state and chats inside the renamed item follow it (PLAN §11; 1.1.0 closed the note).
    pub fn rename(&self, p: &RelPath, new_name: &str) {
        self.sidebar.renaming.set_if_changed(None);
        let trimmed = sage_core::text::trim_ws(new_name).to_owned();
        let snap = self.tree.get();
        let Some(id) = snap.find(p) else { return };
        if trimmed.is_empty() || trimmed == snap.node(id).name {
            return;
        }
        self.move_op("rename", p, move |v, from| v.rename(from, &trimmed));
    }

    /// Moves `p` into the folder `dir` keeping its name (live QA `tree:move`); same follow-up as
    /// [`AppModel::rename`].
    pub fn move_item(&self, p: &RelPath, dir: &RelPath) {
        if self.tree.with(|t| t.find(p).is_none()) || p.parent().as_ref() == Some(dir) {
            return;
        }
        let dir = dir.clone();
        self.move_op("move", p, move |v, from| v.move_to(from, &dir));
    }

    /// A shell rename/move of `p` is in flight.
    pub fn is_moving(&self, p: &RelPath) -> bool {
        self.moving.borrow().contains(p)
    }

    /// Any shell or agent rename/move is in flight (live QA `wait:idle`).
    pub fn has_moves_in_flight(&self) -> bool {
        !self.moving.borrow().is_empty()
    }

    /// The chat agent starts moving/renaming notes or folders (a tool call or its undo). Its vault
    /// tree event lands before the result, so until [`AppModel::agent_move_finished`] every path counts
    /// as present: the open note, chat scope and tree state are kept.
    pub fn agent_move_began(&self) {
        self.moving.borrow_mut().push(RelPath::root());
    }

    /// One agent move landed: `moves` (old → new; empty = nothing moved) are
    /// re-pointed like a shell rename ([`AppModel::paths_moved`]). Renames by other apps keep 1.1.0
    /// behaviour (the note closes).
    pub fn agent_move_finished(&self, moves: &[(RelPath, RelPath)]) {
        {
            let mut moving = self.moving.borrow_mut();
            if let Some(i) = moving.iter().position(RelPath::is_root) {
                moving.remove(i);
            }
        }
        if !moves.is_empty() {
            self.paths_moved(moves);
        }
        self.revalidate_tree();
    }

    fn move_op(
        &self,
        what: &'static str,
        p: &RelPath,
        op: impl FnOnce(&sage_vault::Vault, &RelPath) -> Result<RelPath, sage_vault::VaultError> + Send + 'static,
    ) {
        self.flush_all();
        self.moving.borrow_mut().push(p.clone());
        let from = p.clone();
        // `vault_op` refreshes the tree first: the `moving` guard keeps state under `from` until
        // `paths_moved` re-points it, so the open note is never closed in between.
        self.vault_op(
            move |v| {
                let r = op(v, &from);
                (from, r)
            },
            move |m, (from, r)| {
                {
                    let mut moving = m.moving.borrow_mut();
                    if let Some(i) = moving.iter().position(|x| *x == from) {
                        moving.remove(i);
                    }
                }
                match r {
                    Ok(to) => m.paths_moved(&[(from, to)]),
                    Err(e) => log_op(what, &e),
                }
                // Re-validate without the guard (a failed op leaves everything where it was).
                m.revalidate_tree();
            },
        );
    }

    /// Re-points everything that names a moved/renamed path (`from` → `to`, vault-relative): search
    /// recents, expanded folders, the open note (kept open at its new path), tree cursor and
    /// multi-selection, the visible chat's context and scope, and the stored chats bound to it.
    pub fn paths_moved(&self, moves: &[(RelPath, RelPath)]) {
        let Some(root) = self.vault_root.get() else { return };
        let mut list = Settings.search_recents();
        for (from, to) in moves {
            list = recents::rename(&list, &root.join(from.as_str()), &root.join(to.as_str()));
        }
        Settings.set_search_recents(&list);
        self.set_expanded_map(|set| {
            let moved: Vec<RelPath> = set.iter().filter(|e| moved_path(e, moves).is_some()).cloned().collect();
            for e in moved {
                set.remove(&e);
                if let Some(n) = moved_path(&e, moves) {
                    set.insert(n);
                }
            }
        });
        if let Some(n) = self.router.selected.get().and_then(|s| moved_path(&s, moves)) {
            self.select(Some(n));
        }
        if let Some(n) = self.sidebar.cursor.get().and_then(|c| moved_path(&c, moves)) {
            self.sidebar.cursor.set(Some(n));
        }
        if self.sidebar.multi.with(|m| m.iter().any(|p| moved_path(p, moves).is_some())) {
            self.sidebar.multi.update(|m| {
                for p in m.iter_mut() {
                    if let Some(n) = moved_path(p, moves) {
                        *p = n;
                    }
                }
            });
        }
        if let Some(ctx) = moved_context(&self.router.chat_context.get(), &root, moves) {
            self.router.chat_context.set(ctx);
        }
        if let Some(c) = self.chat() {
            c.paths_moved(moves);
        }
        if let Some(agent) = self.services.agent.clone() {
            let moves = moves.to_vec();
            std::thread::Builder::new()
                .name("sage-shell-chats".into())
                .spawn(move || {
                    let store = agent.sessions();
                    for s in store.list(&root) {
                        if let Some(ctx) = moved_context(&s.context, &root, &moves) {
                            store.set_context(s.id, ctx);
                        }
                    }
                })
                .expect("spawn chat re-point");
        }
    }

    /// Context menu / Delete key / ⌘⌫ on one node: ask first (`deleteItem`).
    pub fn request_delete(&self, p: &RelPath) {
        let snap = self.tree.get();
        let Some(id) = snap.find(p) else { return };
        let n = snap.node(id);
        let req = DeleteRequest { paths: vec![p.clone()], folder: n.kind == NodeKind::Folder, name: n.display_name().to_owned() };
        self.pending_delete.set(Some(req.clone()));
        let alert = self.hooks.borrow().delete_alert.clone();
        if let Some(a) = alert {
            a(&req);
        }
    }

    /// ⌘⌫ from the menu (`deleteSelectedFile`): the tree's cursor/multi-selection when the tree is focused,
    /// else the open note — always with a confirmation for a single item.
    pub fn delete_selected(&self) {
        if self.sidebar.focused.get() {
            self.delete_from_tree();
            return;
        }
        if let Some(p) = self.router.selected.get() {
            self.request_delete(&p);
        }
    }

    /// Tree Delete key (`onDeleteKey`): multi-selection without a prompt (1.1.0), else the cursor node.
    pub fn delete_from_tree(&self) -> bool {
        if self.sidebar.renaming.with(Option::is_some) {
            return false;
        }
        let multi = self.sidebar.multi.get();
        if !multi.is_empty() {
            self.sidebar.multi.set(Vec::new());
            self.delete_now(multi);
            return true;
        }
        match self.sidebar.cursor.get() {
            Some(c) => {
                self.request_delete(&c);
                true
            }
            None => false,
        }
    }

    pub fn cancel_delete(&self) {
        self.pending_delete.set_if_changed(None);
    }

    /// The alert's destructive button (`performDelete`).
    pub fn confirm_delete(&self) {
        if let Some(req) = self.pending_delete.get() {
            self.pending_delete.set(None);
            self.delete_now(req.paths);
        }
    }

    /// Trash `paths` (`performDelete`/`deleteMany`): clean up chats bound to them, close the open note if it
    /// is affected (flushed first), trash on a worker, toast «🗑 Deleted».
    pub fn delete_now(&self, paths: Vec<RelPath>) {
        if paths.is_empty() {
            return;
        }
        self.cleanup_contexts(&paths);
        let affects_open = self.router.selected.get().is_some_and(|s| paths.iter().any(|p| s.starts_with(p)));
        if affects_open {
            self.flush_all();
            self.select(None);
        }
        let ps = paths.clone();
        self.vault_op(
            move |v| v.trash(&ps),
            move |m, r| {
                if let Err(e) = r {
                    log_op("trash", &e);
                }
                if let Some(root) = m.vault_root.get() {
                    let mut list = Settings.search_recents();
                    for p in &paths {
                        list = recents::remove(&list, &root.join(p.as_str()));
                    }
                    Settings.set_search_recents(&list);
                }
                m.toasts.success("🗑", t(Key::ChatDeleted));
            },
        );
    }

    /// `cleanupContexts(forDeletedPath:)`: the visible chat of a deleted path falls back to the vault chat,
    /// its tasks are cancelled, stored sessions bound to it are deleted (worker).
    fn cleanup_contexts(&self, paths: &[RelPath]) {
        let Some(root) = self.vault_root.get() else { return };
        let abs: Vec<PathBuf> = paths.iter().map(|p| root.join(p.as_str())).collect();
        let affected = move |ctx: &ChatContext| match ctx {
            ChatContext::File { path, .. } | ChatContext::Folder { path, .. } => abs.iter().any(|a| Path::new(path).starts_with(a)),
            _ => false,
        };
        if affected(&self.router.chat_context.get()) {
            self.router.chat_context.set(ChatContext::Vault);
            if self.router.view.get() == AppView::Chat
                && let Some(c) = self.chat()
            {
                c.open_for_scope(ChatContext::Vault);
            }
        }
        self.tasks.update(|r| {
            let gone: Vec<String> = r
                .entries()
                .iter()
                .filter(|(_, e)| match &e.route {
                    AITaskRoute::OpenChat(ctx) => affected(ctx),
                    AITaskRoute::OpenInline { path } => {
                        affected(&ChatContext::File { name: String::new(), path: path.clone() })
                    }
                    _ => false,
                })
                .map(|(k, _)| k.clone())
                .collect();
            r.prune(|k| !gone.iter().any(|g| g == k));
        });
        if let Some(agent) = self.services.agent.clone() {
            std::thread::Builder::new()
                .name("sage-shell-chats".into())
                .spawn(move || {
                    let store = agent.sessions();
                    for s in store.list(&root) {
                        if affected(&s.context) {
                            agent.cancel_running(s.id);
                            store.delete(s.id);
                        }
                    }
                })
                .expect("spawn chat cleanup");
        }
    }

    /// Workspace switcher / Settings «Change» / empty-state «Open folder» (`openFolder`).
    pub fn change_vault(&self) {
        let pick = self.hooks.borrow().pick_folder.clone();
        let Some(dir) = pick.and_then(|f| f()) else { return };
        self.set_vault(&dir);
        self.toasts.success("📂", t(Key::ToastFolderOpened));
    }

    /// `settings.setVault(url:)` + rebind.
    pub fn set_vault(&self, dir: &Path) {
        Settings.set_vault(dir);
        let root = Settings.resolve_vault();
        if self.canonical(root.as_deref()) != self.vault_root.get() {
            self.bind_vault(root);
        }
    }

    // MARK: - deep links

    /// `sage://open?path=&root=` (already validated by [`crate::deeplink`]).
    pub fn open_external(&self, file: PathBuf, vault_root: Option<PathBuf>) {
        match vault_root {
            None => {
                if let Some(p) = self.rel_of(&file) {
                    self.open_note(&p);
                }
            }
            Some(root) => {
                *self.pending_external.borrow_mut() = Some(std::fs::canonicalize(&file).unwrap_or(file));
                Settings.set_vault(&root);
                self.bind_vault(Settings.resolve_vault());
            }
        }
        let activate = self.hooks.borrow().activate.clone();
        if let Some(a) = activate {
            a();
        }
    }

    // MARK: - sidebar tree

    fn set_expanded(&self, set: HashSet<RelPath>) {
        // Value first, revision second: `State::set` of an animated change may first flush a pending
        // plain render (kit-ui transaction separation) — that render must not cache the old set under
        // the new revision.
        self.sidebar.expanded.set(set);
        self.sidebar.expanded_rev.set(self.sidebar.expanded_rev.get() + 1);
    }

    fn set_expanded_map(&self, f: impl FnOnce(&mut HashSet<RelPath>)) {
        let mut set = self.sidebar.expanded.get();
        let before = set.len();
        let snapshot = set.clone();
        f(&mut set);
        if set.len() != before || set != snapshot {
            self.set_expanded(set);
        }
    }

    pub fn is_expanded(&self, p: &RelPath) -> bool {
        self.sidebar.expanded.with(|s| s.contains(p))
    }

    pub fn expand(&self, p: &RelPath) {
        if !self.is_expanded(p) {
            let p = p.clone();
            self.set_expanded_map(|s| {
                s.insert(p);
            });
        }
    }

    /// Folder click / Return (`withAnimation(SageMotion.smooth)` on `expanded`).
    pub fn toggle_folder(&self, p: &RelPath) {
        let p = p.clone();
        with_animation(SageMotion::smooth(), || {
            self.set_expanded_map(|s| {
                if !s.remove(&p) {
                    s.insert(p);
                }
            })
        });
    }

    /// `ensureVisible(id:)`.
    pub fn ensure_visible(&self, p: &RelPath) {
        let anc = tree::ancestors_to_expand(&self.tree.get(), p);
        if anc.iter().any(|a| !self.is_expanded(a)) {
            self.set_expanded_map(|s| s.extend(anc));
        }
    }

    /// Cached flat rows (recomputed only on snapshot / sort / expanded change).
    pub fn flat(&self) -> Flat {
        let snap = self.tree.get();
        let sort = self.sidebar.sort.get();
        let rev = self.sidebar.expanded_rev.get();
        if let Some(f) = self.sidebar.flat.borrow().as_ref()
            && Arc::ptr_eq(&f.snapshot, &snap)
            && f.sort == sort
            && f.expanded_rev == rev
        {
            return f.clone();
        }
        let rows: Rc<[tree::FlatRow]> = self.sidebar.expanded.with(|e| tree::flatten(&snap, e, sort)).into();
        let f = Flat { snapshot: snap, rows, sort, expanded_rev: rev };
        *self.sidebar.flat.borrow_mut() = Some(f.clone());
        f
    }

    pub fn set_sort(&self, s: SidebarSort) {
        Settings.set_sidebar_sort(s);
        self.sidebar.sort.set_if_changed(s);
    }

    pub fn set_sidebar_width(&self, w: f64) {
        let w = w.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        self.sidebar.width.set_if_changed(w);
        Settings.set_sidebar_width(w);
    }

    /// Row click (`handleTap`): ⌘ toggles multi-selection, ⇧ selects the range from the anchor, plain
    /// click toggles a folder or opens a note.
    pub fn tap_row(&self, p: &RelPath, mods: Modifiers) {
        self.sidebar.focused.set_if_changed(true);
        let anchor = self.sidebar.cursor.get().or_else(|| self.router.selected.get());
        self.sidebar.cursor.set_if_changed(Some(p.clone()));
        if mods.contains(Modifiers::COMMAND) {
            self.sidebar.multi.update(|m| match m.iter().position(|x| x == p) {
                Some(i) => {
                    m.remove(i);
                }
                None => m.push(p.clone()),
            });
            return;
        }
        if mods.contains(Modifiers::SHIFT) {
            let flat = self.flat();
            match (anchor.and_then(|a| flat.index_of(&a)), flat.index_of(p)) {
                (Some(a), Some(b)) => {
                    let range: Vec<RelPath> = (a.min(b)..=a.max(b)).map(|i| flat.path(i).clone()).collect();
                    self.sidebar.multi.update(|m| {
                        for r in range {
                            if !m.contains(&r) {
                                m.push(r);
                            }
                        }
                    });
                }
                _ => self.sidebar.multi.update(|m| {
                    if !m.contains(p) {
                        m.push(p.clone());
                    }
                }),
            }
            return;
        }
        self.sidebar.multi.set_if_changed(Vec::new());
        let is_folder = self.tree.with(|t| t.find(p).is_some_and(|id| t.node(id).kind == NodeKind::Folder));
        if is_folder {
            self.toggle_folder(p);
        } else {
            self.open_note(p);
        }
    }

    /// ↑ / ↓ (`moveCursor`); ⇧ extends the multi-selection, plain moves open notes.
    pub fn move_cursor(&self, down: bool, shift: bool) {
        let flat = self.flat();
        if flat.is_empty() {
            return;
        }
        let cur = self
            .sidebar
            .cursor
            .get()
            .and_then(|c| flat.index_of(&c))
            .or_else(|| self.router.selected.get().and_then(|s| flat.index_of(&s)));
        let next = match cur {
            None => 0,
            Some(i) if down => (i + 1).min(flat.len() - 1),
            Some(i) => i.saturating_sub(1),
        };
        let p = flat.path(next).clone();
        self.sidebar.cursor.set(Some(p.clone()));
        self.request_scroll(&p);
        if shift {
            self.sidebar.multi.update(|m| {
                if let Some(i) = cur {
                    let c = flat.path(i).clone();
                    if !m.contains(&c) {
                        m.push(c);
                    }
                }
                if !m.contains(&p) {
                    m.push(p.clone());
                }
            });
        } else {
            self.sidebar.multi.set_if_changed(Vec::new());
            if !flat.rows[next].is_folder {
                self.open_note(&p);
            }
        }
    }

    /// Return on the tree (`onReturnKey`).
    pub fn return_key(&self) -> bool {
        if self.sidebar.renaming.with(Option::is_some) {
            return false;
        }
        let Some(c) = self.sidebar.cursor.get() else { return false };
        let is_folder = self.tree.with(|t| t.find(&c).map(|id| t.node(id).kind == NodeKind::Folder));
        match is_folder {
            Some(true) => self.toggle_folder(&c),
            Some(false) => self.open_note(&c),
            None => return false,
        }
        true
    }

    /// Exactly one highlighted row (`rowSelected`): multi-selection always; the cursor while the tree is
    /// focused; otherwise the highlighted node.
    pub fn row_selected(&self, p: &RelPath, highlighted: Option<&RelPath>) -> bool {
        if self.sidebar.multi.with(|m| m.contains(p)) {
            return true;
        }
        if self.sidebar.focused.get()
            && let Some(c) = self.sidebar.cursor.get()
        {
            return c == *p;
        }
        highlighted == Some(p)
    }

    // MARK: - git auto-sync (RootView.swift:502-593)

    pub fn git_policy(&self) -> git_sync::Policy {
        git_sync::Policy {
            autosync: Settings.git_autosync(),
            freq: Settings.git_freq(),
            connected: Settings.git_remote().is_some(),
            forced_off: self.options.git_forced_off,
        }
    }

    /// `refreshGitBinding`: `sage.git.remote` = the current vault's `origin` (worker), then the timer.
    pub fn refresh_git_binding(&self) {
        let Some(b) = self.binding() else {
            Settings.set_git_remote(None);
            self.restart_git_timer();
            return;
        };
        let id = self.id;
        std::thread::Builder::new()
            .name("sage-git-info".into())
            .spawn(move || {
                let remote = git_sync::remote_binding(b.vault.git().info().as_ref().map(|i| i.remote_url.as_str()));
                id.hop(move |m| {
                    if Settings.git_remote() != remote {
                        Settings.set_git_remote(remote.as_deref());
                    }
                    m.restart_git_timer();
                });
            })
            .expect("spawn git info");
    }

    /// `startGitAutoSync`: periodic timer for 5 min / hourly.
    pub fn restart_git_timer(&self) {
        let interval = self.git_policy().timer_interval();
        let me = self.me.clone();
        *self.git.periodic.borrow_mut() = interval.map(|i| {
            Timer::repeating(i, move || {
                if let Some(m) = me.upgrade() {
                    m.run_auto_sync();
                }
            })
        });
    }

    /// Editor saved a note (`.sageLocalEdit`) / an AI answer finished → debounced on-change sync.
    pub fn on_local_edit(&self) {
        self.schedule_on_change_sync();
    }

    fn schedule_on_change_sync(&self) {
        if !self.git_policy().syncs_on_change() || self.git.in_flight.get() {
            return;
        }
        let me = self.me.clone();
        *self.git.debounce.borrow_mut() = Some(Timer::once(git_sync::ON_CHANGE_DEBOUNCE, move || {
            if let Some(m) = me.upgrade()
                && git_sync::outside_cooldown(m.git.last_sync.get(), Instant::now())
            {
                m.run_auto_sync();
            }
        }));
    }

    pub fn git_sync_in_flight(&self) -> bool {
        self.git.in_flight.get()
    }

    /// `runAutoSync`: silent on success, toast on failure.
    pub fn run_auto_sync(&self) {
        if !self.git_policy().may_auto_sync() {
            return;
        }
        self.sync_git(None);
    }

    /// One sync through the save guard (auto-sync and Settings «Sync now»): flush the editor BEFORE the
    /// commit, pause its debounced saves, sync on a worker, refresh the tree, resume saves and report.
    pub fn sync_git(&self, done: Option<Box<dyn FnOnce(&sage_core::git::GitSyncOutcome) + Send>>) {
        if self.git.in_flight.get() {
            return;
        }
        let Some(b) = self.binding() else { return };
        self.git.in_flight.set(true);
        let editor = self.editor();
        if let Some(e) = &editor {
            e.flush_save();
            e.git_sync_began();
        }
        let message = sage_core::formatting::git_commit_message(t(Key::GitCommitAutoSync), SystemTime::now(), None);
        let id = self.id;
        let manual = done.is_some();
        std::thread::Builder::new()
            .name("sage-git-sync".into())
            .spawn(move || {
                let outcome = b.vault.git().sync(&message);
                b.vault.refresh();
                id.hop(move |m| {
                    m.git.last_sync.set(Some(Instant::now()));
                    m.git.in_flight.set(false);
                    m.sync_tree();
                    if let Some(e) = m.editor() {
                        e.git_sync_ended();
                    }
                    let (icon, text, is_error) = localization::git_sync_toast(&outcome, m.language.get());
                    if is_error {
                        m.toasts.error(icon, &text);
                    } else if manual {
                        m.toasts.success(icon, &text);
                    }
                    if let Some(d) = done {
                        d(&outcome);
                    }
                });
            })
            .expect("spawn git sync");
    }

    // MARK: - lifecycle hooks

    /// `NSApplication.didBecomeActive`: prune, auto-sync, update check, pending one-time notices.
    pub fn did_become_active(&self) {
        self.sync_tree();
        self.run_auto_sync();
        let up = self.updater.borrow().clone();
        if let Some(u) = up {
            u.did_become_active();
        }
        self.show_pending_notices();
    }

    /// One-time notices, shown when the user first sees the window (a hidden login-item launch waits for
    /// the activation): the 1.x `chats.json` could not be imported (migration M6; the file is kept).
    pub fn show_pending_notices(&self) {
        if self.onboarded.get() && Settings.chats_import_notice() {
            Settings.set_chats_import_notice(false);
            self.toast_error("⚠️", t(Key::ToastChatsImportFailed));
        }
    }

    /// `applicationShouldTerminate`: the editor pulls the JS debounce tail and writes it, then `done`
    /// lets AppKit continue (→ `will_terminate`: flush + `updater::apply_pending_on_quit`). `false` =
    /// no editor, terminate now.
    pub fn prepare_quit(&self, done: Box<dyn FnOnce()>) -> bool {
        match self.editor() {
            Some(e) => {
                e.flush_all(done);
                true
            }
            None => false,
        }
    }

    /// `.sageFlushAll`: the editor writes unsaved text synchronously.
    pub fn flush_all(&self) {
        if let Some(e) = self.editor() {
            e.flush_save();
        }
    }

    /// Updater events (`UpdaterViewModel` @Published) → toast / What's New.
    pub fn on_updater_event(&self, e: kit_updater::UpdaterEvent) {
        match e {
            kit_updater::UpdaterEvent::Phase(phase) => {
                if let Some(t) = crate::updater::toast_for(&phase) {
                    let route = match t.route {
                        crate::updater::ToastRoute::RestartUpdate => AITaskRoute::RestartUpdate,
                        crate::updater::ToastRoute::OpenUpdates => AITaskRoute::OpenUpdates,
                    };
                    let kind = if t.success { ToastKind::Success } else { ToastKind::Info };
                    self.toasts.show(t.icon, &t.text, kind, None, Some((t.action_label.to_owned(), ToastRoute::Task(route))));
                }
            }
            kit_updater::UpdaterEvent::WhatsNew(w) => self.whats_new.set(w),
            kit_updater::UpdaterEvent::AutoUpdate(_) => {}
        }
        // Settings › Updates reads the service's phase on every render.
        invalidate();
    }

    /// What's New closed (OK / Esc / backdrop / «Try chat»): records the version as announced.
    pub fn dismiss_whats_new(&self) {
        if self.replaying_showcase.get() {
            self.replaying_showcase.set(false);
            return;
        }
        let up = self.updater.borrow().clone();
        match up {
            Some(u) => u.dismiss_whats_new(),
            None => Settings.set_whats_new_version(Some(sage_core::APP_VERSION)),
        }
        self.whats_new.set(None);
    }

    /// Starts the updater once the main shell is shown (1.x `.task`).
    pub fn start_updater(&self) {
        if self.updater.borrow().is_some() {
            return;
        }
        let id = self.id;
        let svc = crate::updater::start(Arc::new(move |e| id.hop(move |m| m.on_updater_event(e))));
        *self.updater.borrow_mut() = svc;
    }
}

impl Drop for AppModel {
    fn drop(&mut self) {
        let id = self.id.0;
        let _ = MODELS.try_with(|m| m.borrow_mut().retain(|(i, _)| *i != id));
    }
}

/// Where `p` lives after `moves` (`from` → `to`; `p` is `from` or inside it); `None` = not moved.
pub fn moved_path(p: &RelPath, moves: &[(RelPath, RelPath)]) -> Option<RelPath> {
    moves.iter().find_map(|(from, to)| p.strip_prefix(from).map(|rest| to.join_rel(&rest)))
}

/// A file/folder chat context (absolute path under `root`) re-pointed by `moves`; `None` = unaffected.
pub fn moved_context(ctx: &ChatContext, root: &Path, moves: &[(RelPath, RelPath)]) -> Option<ChatContext> {
    let rel = |path: &str| RelPath::new(Path::new(path).strip_prefix(root).ok()?.to_str()?).ok();
    match ctx {
        ChatContext::File { path, .. } => {
            let n = moved_path(&rel(path)?, moves)?;
            Some(ChatContext::File { name: n.name().to_owned(), path: root.join(n.as_str()).to_string_lossy().into_owned() })
        }
        ChatContext::Folder { path, file_count, .. } => {
            let n = moved_path(&rel(path)?, moves)?;
            Some(ChatContext::Folder {
                name: n.name().to_owned(),
                file_count: *file_count,
                path: root.join(n.as_str()).to_string_lossy().into_owned(),
            })
        }
        ChatContext::Vault | ChatContext::Selection { .. } => None,
    }
}

fn engine_status(s: &sage_ai::engine::EngineSnapshot) -> EngineStatus {
    let (_, model) = s.chip_parts();
    EngineStatus { model: model.unwrap_or_else(|| "—".to_owned()), cloud: s.selected.cloud().is_some() }
}

fn log_op(what: &str, e: &sage_vault::VaultError) {
    kit_platform::log::Logger::new("shell").error(&format!("{what} failed: {e}"));
}

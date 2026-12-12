//! Screen wiring (P3 integration, W14): binds the screens other slices own to the shell's model — each
//! screen gets its service handles and callbacks into `AppModel`, the model gets the screen's view builder
//! or port. One place, so a screen's constructor change touches one function.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use kit_ui::prelude::*;
use sage_vault::RelPath;

use crate::migrations;
use crate::model::{AppModel, AppView, ChatPort, ChatTurn, EditorPort, SettingsTab, moved_path};
use sage_tools::Scope;
use crate::ui::chat::panel::{AgentMove, ChatHooks, ChatPanelHandle, ChatPanelModel, ChatServices, chat_panel_in_shell};
use crate::ui::engine_switcher::{EngineLink, EngineUi, engine_footer, engine_settings_section};
use crate::ui::editor::{EditorCallbacks, EditorDeps, EditorHost, outline_toggle_button};
use crate::ui::search::{PaletteActions, SearchPalette, search_overlay};
use crate::ui::onboarding::{OnboardingDeps, OnboardingOutcome, onboarding_view, physical_memory, pick_folder_panel};
use crate::ui::settings::{SettingsDeps, SettingsHost, SystemLoginItem, settings_view};
use crate::ui::whats_new::{WhatsNewFacts, release_notes_card, showcase, whats_new_showcase};

/// Onboarding (W18): built once; finishing binds the written vault and swaps the root to the shell
/// (no transition), a clicked «try asking» prompt goes to the vault chat.
fn install_onboarding(model: &Rc<AppModel>) -> Option<View> {
    let (engines, speech) = (model.services.engines.clone()?, model.services.speech.clone()?);
    let deps = OnboardingDeps {
        engines,
        speech,
        defaults: kit_platform::prefs::standard(),
        motion: !kit_platform::workspace::reduce_motion(),
        pick_folder: Rc::new(pick_folder_panel),
        physical_memory: physical_memory(),
    };
    let w = Rc::downgrade(model);
    let on_finish: Rc<dyn Fn(OnboardingOutcome)> = Rc::new(move |out: OnboardingOutcome| {
        let Some(m) = w.upgrade() else { return };
        m.set_vault(&out.vault);
        m.onboarded.set(true);
        if let Some(q) = out.first_prompt {
            m.ask_vault(&q);
        }
    });
    Some(onboarding_view(deps, on_finish))
}

/// What's New (W18): the built-in 2.0 showcase or the 2.0.x release-notes card.
fn whats_new_view(model: &Rc<AppModel>, facts: &WhatsNewFacts) -> Option<View> {
    let replay = model.replaying_showcase.get();
    let announcement = model.whats_new.get();
    if !replay && announcement.is_none() {
        return None;
    }
    let (wc, wt) = (Rc::downgrade(model), Rc::downgrade(model));
    let close: Rc<dyn Fn()> = Rc::new(move || {
        if let Some(m) = wc.upgrade() {
            m.dismiss_whats_new();
        }
    });
    if replay || announcement.as_ref().is_some_and(|w| w.showcase) {
        let mut facts = facts.clone();
        if let Some(e) = &model.services.engines {
            let snap = e.snapshot();
            facts.engine_label = snap.label();
            facts.engine_local = snap.selected.cloud().is_none();
        }
        let try_chat: Rc<dyn Fn()> = Rc::new(move || {
            if let Some(m) = wt.upgrade() {
                m.dismiss_whats_new();
                m.open_chat(sage_core::chat_model::ChatContext::Vault);
            }
        });
        let motion = !kit_platform::workspace::reduce_motion();
        if replay {
            facts.whisper_freed_bytes = None;
            Some(showcase(facts, motion, false, try_chat, close).branch("tour"))
        } else {
            Some(whats_new_showcase(kit_platform::prefs::standard(), facts, motion, try_chat, close).branch("upgrade"))
        }
    } else {
        let w = announcement?;
        let md = sage_core::release_notes::announcement(&w.body, model.language.get());
        Some(release_notes_card(&w.version, &md, close))
    }
}

/// Settings › everything it needs from the shell (`SettingsView` callbacks of `RootView`).
struct ShellSettings(Weak<AppModel>);

impl SettingsHost for ShellSettings {
    fn change_vault(&self) {
        if let Some(m) = self.0.upgrade() {
            m.change_vault();
        }
    }
    fn vault(&self) -> Option<sage_vault::Vault> {
        self.0.upgrade()?.binding().map(|b| b.vault)
    }
    fn git_sync(&self, done: Box<dyn FnOnce(&sage_core::git::GitSyncOutcome)>) {
        if let Some(m) = self.0.upgrade() {
            m.sync_git(Some(crate::ui::settings::worker::main_only(move |o: &sage_core::git::GitSyncOutcome| done(o))));
        }
    }
    fn git_sync_in_flight(&self) -> bool {
        self.0.upgrade().is_some_and(|m| m.git_sync_in_flight())
    }
    fn git_guard_begin(&self) {
        if let Some(e) = self.0.upgrade().and_then(|m| m.editor()) {
            e.flush_save();
            e.git_sync_began();
        }
    }
    fn git_guard_end(&self) {
        if let Some(m) = self.0.upgrade() {
            if let Some(e) = m.editor() {
                e.git_sync_ended();
            }
            m.sync_tree();
            m.refresh_git_binding();
        }
    }
    fn toast(&self, icon: &str, text: &str, is_error: bool) {
        if let Some(m) = self.0.upgrade() {
            if is_error { m.toast_error(icon, text) } else { m.toast_success(icon, text) }
        }
    }
    fn updater(&self) -> Option<kit_updater::UpdaterService> {
        self.0.upgrade()?.updater.borrow().clone()
    }
    fn replay_whats_new(&self) {
        if let Some(m) = self.0.upgrade() {
            m.replaying_showcase.set(true);
        }
    }
}

/// Objects the wiring keeps alive (palettes, controllers) — the concrete screen handles (QA drives them).
#[derive(Default)]
pub struct Wired {
    search: Rc<RefCell<Option<(PathBuf, SearchPalette)>>>,
    pub editor: Option<EditorHost>,
    pub chat: Option<Rc<ShellChat>>,
}

// MARK: - editor (W15)

impl EditorPort for EditorHost {
    fn view(&self) -> View {
        EditorHost::view(self)
    }
    fn open(&self, note: Option<RelPath>) {
        EditorHost::open(self, note)
    }
    fn flush_save(&self) {
        EditorHost::flush_save(self)
    }
    fn on_external_change(&self, p: &RelPath) {
        EditorHost::on_external_change(self, p)
    }
    fn git_sync_began(&self) {
        EditorHost::git_sync_began(self)
    }
    fn git_sync_ended(&self) {
        EditorHost::git_sync_ended(self)
    }
    fn set_vault(&self, vault: Option<sage_vault::Vault>) {
        EditorHost::set_vault(self, vault)
    }
    fn set_vault_has_notes(&self, has: bool) {
        EditorHost::set_vault_has_notes(self, has)
    }
    fn set_spellcheck(&self, on: bool) {
        EditorHost::set_spellcheck(self, on)
    }
    fn set_theme(&self, p: &sage_design::tokens::ThemePalette) {
        EditorHost::set_theme(self, p)
    }
    fn invoke_inline_ai(&self) {
        EditorHost::invoke_inline_ai(self)
    }
    fn ask_in_chat(&self) {
        EditorHost::ask_in_chat(self)
    }
    fn flush_all(&self, done: Box<dyn FnOnce()>) {
        EditorHost::flush_all(self, done)
    }
    fn refresh_strings(&self) {
        EditorHost::refresh_strings(self)
    }
    fn is_ready(&self) -> bool {
        EditorHost::is_ready(self)
    }
    fn loaded(&self) -> Option<RelPath> {
        EditorHost::loaded(self)
    }
    fn text(&self) -> Option<String> {
        EditorHost::text(self)
    }
    fn insert_text(&self, text: &str) {
        EditorHost::insert_ai_result(self, text)
    }
    fn set_visible(&self, on: bool) {
        EditorHost::set_visible(self, on)
    }
}

fn editor_host(model: &Rc<AppModel>, chat: &Rc<ShellChat>) -> EditorHost {
    let w = Rc::downgrade(model);
    let wm = |f: fn(&AppModel)| {
        let w = w.clone();
        Rc::new(move || {
            if let Some(m) = w.upgrade() {
                f(&m);
            }
        }) as Rc<dyn Fn()>
    };
    let (wo, ws, wa, ca) = (w.clone(), w.clone(), w.clone(), Rc::downgrade(chat));
    let callbacks = EditorCallbacks {
        on_open_note: Rc::new(move |p: RelPath| {
            if let Some(m) = wo.upgrade() {
                m.open_note(&p);
            }
        }),
        on_ask_chat: Rc::new(move |quote: Option<sage_ai::Attachment>| {
            let Some(m) = wa.upgrade() else { return };
            // ⌘L / «В чат»: the chat of the open note, with the quote attached.
            let ctx = m
                .router
                .selected
                .get()
                .and_then(|p| Some((m.abs_of(&p)?, p)))
                .map(|(abs, p)| sage_core::chat_model::ChatContext::File { name: p.name().to_owned(), path: abs.to_string_lossy().into_owned() })
                .unwrap_or(sage_core::chat_model::ChatContext::Vault);
            m.open_chat(ctx);
            if let (Some(sage_ai::Attachment::Quote { note, lines, text }), Some(c)) = (quote, ca.upgrade()) {
                c.with(|p| p.ask_about_selection(note, lines, text));
            }
        }),
        on_selection: Rc::new(move |text: String| {
            if let Some(m) = ws.upgrade() {
                m.set_selection_text(Some(text));
            }
        }),
        on_new_note: Rc::new({
            let w = w.clone();
            move || {
                if let Some(m) = w.upgrade() {
                    m.create_note(None);
                }
            }
        }),
        on_open_folder: wm(|m| m.change_vault()),
        on_local_edit: wm(|m| m.on_local_edit()),
    };
    EditorHost::new(EditorDeps { agent: model.services.agent.clone() }, callbacks)
}

// MARK: - chat (W11/W12)

/// The chat panel of the open vault (created on the first vault bind: the panel is per vault).
pub struct ShellChat {
    model: Weak<AppModel>,
    handle: RefCell<Option<ChatPanelHandle>>,
}

impl ShellChat {
    /// Runs `f` on the panel model (no-op before a vault is bound or while it is borrowed).
    pub fn with(&self, f: impl FnOnce(&mut ChatPanelModel)) {
        let h = self.handle.borrow().clone();
        if let Some(h) = h
            && let Ok(mut m) = h.try_borrow_mut()
        {
            f(&mut m);
        }
    }

    pub fn handle(&self) -> Option<ChatPanelHandle> {
        self.handle.borrow().clone()
    }

    fn hooks(&self) -> ChatHooks {
        let w = self.model.clone();
        let (wn, wr, wt, wi, wl, wg, ws) = (w.clone(), w.clone(), w.clone(), w.clone(), w.clone(), w.clone(), w.clone());
        let (wb, wc) = (w.clone(), w.clone());
        let model_id = w.upgrade().map(|m| m.id());
        ChatHooks {
            shell_overlay_open: Rc::new(move || w.upgrade().is_some_and(|m| {
                m.sidebar.engine_menu.get() || m.router.search_open.get() || m.replaying_showcase.get()
                    || m.whats_new.with(Option::is_some) || m.pending_delete.with(Option::is_some)
            })),
            open_note: Rc::new(move |p: &RelPath| {
                if let Some(m) = wn.upgrade() {
                    m.open_note(p);
                }
            }),
            reveal_in_sidebar: Rc::new(move |p: &RelPath| {
                if let Some(m) = wr.upgrade() {
                    m.reveal_in_sidebar(p);
                }
            }),
            open_settings: Rc::new(move |tab: &'static str| {
                if let Some(m) = ws.upgrade() {
                    m.open_settings(SettingsTab::from_raw(tab).unwrap_or_default());
                }
            }),
            show_toast: Rc::new(move |text: String, is_error: bool| {
                if let Some(m) = wt.upgrade() {
                    if is_error { m.toast_error("⚠️", &text) } else { m.toast_success("✦", &text) }
                }
            }),
            insert_at_cursor: Rc::new(move |text: String| {
                let Some(m) = wi.upgrade() else { return false };
                if m.router.selected.with(Option::is_none) {
                    return false;
                }
                let host = crate::lifecycle::app().and_then(|a| a.wired.borrow().editor.clone());
                match host {
                    Some(h) => {
                        h.insert_ai_result(&text);
                        m.go(AppView::Editor);
                        true
                    }
                    None => false,
                }
            }),
            location: Rc::new(move || match wl.upgrade() {
                Some(m) => {
                    let l = m.location();
                    (l.cwd, l.current_note)
                }
                None => (RelPath::root(), None),
            }),
            before_send: Rc::new(move || {
                if let Some(m) = wb.upgrade() {
                    m.flush_all();
                }
            }),
            notes_changed: Rc::new(move |paths: &[RelPath]| {
                let Some(m) = wc.upgrade() else { return };
                let open = m.router.selected.get();
                if let (Some(open), Some(e)) = (open, m.editor())
                    && paths.contains(&open)
                {
                    e.on_external_change(&open);
                }
            }),
            git_commit: Rc::new(move || wg.upgrade().is_some_and(|m| !m.git_policy().forced_off && sage_core::settings::Settings.git_autosync() && sage_core::settings::Settings.git_remote().is_some())),
            // Called on the agent's worker: hop in order, ahead of the vault's own tree event.
            agent_moves: Arc::new(move |ev: AgentMove| {
                if let Some(id) = model_id {
                    id.hop(move |m| match ev {
                        AgentMove::Began => m.agent_move_began(),
                        AgentMove::Finished(moves) => m.agent_move_finished(&moves),
                    });
                }
            }),
        }
    }
}

impl ChatPort for ShellChat {
    fn view(&self) -> View {
        match self.handle() {
            Some(h) => {
                let (leading, motion) = self.model.upgrade().map_or((0.0, None), |m| {
                    let open = m.router.sidebar_open.get();
                    let leading = if open { m.sidebar.width.get() } else { 0.0 };
                    let motion = m.sidebar.slide.borrow().is_some().then(|| sage_design::motion::SageMotion::pane(open));
                    (leading, motion)
                });
                chat_panel_in_shell(&h, leading, motion)
            }
            None => EmptyView::new().into_view(),
        }
    }
    fn open_for_scope(&self, ctx: sage_core::chat_model::ChatContext) {
        self.with(|p| p.open_for_scope(ctx));
    }
    fn ask(&self, query: String) {
        self.with(|p| p.ask(query));
    }
    fn new_chat(&self) {
        self.with(|p| p.new_chat());
    }
    fn toggle_rail(&self) {
        self.with(|p| p.toggle_rail());
    }
    fn focus_rail_search(&self) {
        self.with(|p| p.focus_rail_search());
    }
    fn set_vault(&self, vault: Option<(sage_vault::Vault, sage_vault::search::SearchIndex)>) {
        let Some((vault, index)) = vault else {
            self.handle.borrow_mut().take();
            return;
        };
        if self.handle.borrow().is_some() {
            self.with(|p| p.set_vault(vault, index));
            return;
        }
        let Some(m) = self.model.upgrade() else { return };
        let (Some(agent), Some(engines)) = (m.services.agent.clone(), m.services.engines.clone()) else { return };
        let svc = ChatServices { agent, engines, vault, index, speech: m.services.speech.clone(), hooks: self.hooks() };
        *self.handle.borrow_mut() = Some(ChatPanelModel::new_handle(svc));
    }
    fn set_visible(&self, visible: bool) {
        self.with(|p| p.set_visible(visible));
    }
    /// The visible chat's scope follows a moved note/folder (stored chats: [`AppModel::paths_moved`]).
    fn paths_moved(&self, moves: &[(RelPath, RelPath)]) {
        self.with(|p| {
            let moved = match &p.scope {
                Scope::Folder(x) => moved_path(x, moves).map(Scope::Folder),
                Scope::Note(x) => moved_path(x, moves).map(Scope::Note),
                Scope::Vault => None,
            };
            if let Some(s) = moved {
                p.scope = s;
                invalidate();
            }
        });
    }
    fn send_text(&self, text: String) {
        self.with(|p| {
            p.composer.value.set(ComposerValue::plain(text));
            p.send();
        });
    }
    fn turn(&self) -> ChatTurn {
        let Some(h) = self.handle() else { return ChatTurn::default() };
        let Ok(p) = h.try_borrow() else { return ChatTurn { running: true, ..ChatTurn::default() } };
        let list = p.messages.borrow();
        let answer = list.last_answer();
        let last_tool = answer.and_then(|m| {
            m.parts.iter().rev().find_map(|part| match part {
                sage_ai::Part::Step { tool, .. } => Some(tool.clone()),
                _ => None,
            })
        });
        let error = answer.and_then(|m| {
            m.parts.iter().find_map(|part| match part {
                sage_ai::Part::Error { error, .. } => Some(error.to_string()),
                _ => None,
            })
        });
        ChatTurn { running: p.is_running(), last_tool, error, messages: list.len() }
    }
}

/// Search palette of the current vault (recreated after a vault switch).
fn search_palette(model: &Rc<AppModel>, slot: &Rc<RefCell<Option<(PathBuf, SearchPalette)>>>) -> Option<SearchPalette> {
    let b = model.binding()?;
    let root = b.vault.root().to_path_buf();
    if let Some((r, p)) = slot.borrow().as_ref()
        && *r == root
    {
        return Some(p.clone());
    }
    let (mo, mr, ma) = (Rc::downgrade(model), Rc::downgrade(model), Rc::downgrade(model));
    let actions = PaletteActions {
        open_note: Rc::new(move |p: RelPath| {
            if let Some(m) = mo.upgrade() {
                m.open_note(&p);
            }
        }),
        reveal: Rc::new(move |p: RelPath| {
            if let Some(m) = mr.upgrade() {
                m.reveal_in_sidebar(&p);
            }
        }),
        ask: Rc::new(move |q: String| {
            if let Some(m) = ma.upgrade() {
                m.ask_vault(&q);
            }
        }),
    };
    let palette = SearchPalette::new(b.index.clone(), b.vault.clone(), model.router.search_open.clone(), actions);
    *slot.borrow_mut() = Some((root, palette.clone()));
    Some(palette)
}

/// Installs every available screen into `model.screens` / its ports. Returns what must stay alive.
pub fn install_screens(model: &Rc<AppModel>, report: Option<&migrations::Report>) -> Wired {
    let mut wired = Wired::default();
    let chat = Rc::new(ShellChat { model: Rc::downgrade(model), handle: RefCell::new(None) });
    model.install_chat(chat.clone());
    let editor = editor_host(model, &chat);
    editor.set_spellcheck(sage_core::settings::Settings.spellcheck());
    editor.set_theme(&model.palette());
    model.install_editor(Rc::new(editor.clone()));
    wired.editor = Some(editor.clone());
    wired.chat = Some(chat);
    let mut screens = model.screens.borrow_mut();
    let (m, slot) = (Rc::downgrade(model), wired.search.clone());
    screens.search = Some(Rc::new(move || match m.upgrade().and_then(|m| search_palette(&m, &slot)) {
        Some(p) => search_overlay(&p),
        None => EmptyView::new().into_view(),
    }));
    // Engine switcher (W10): one EngineUi (holds the store subscription) for the sidebar footer and
    // Settings › AI; its «Подключить… / Скачать…» links open Settings › AI.
    let engine_ui = model.services.engines.clone().map(|store| {
        let w = Rc::downgrade(model);
        EngineUi::new(
            store,
            Rc::new(move |_l: EngineLink| {
                if let Some(m) = w.upgrade() {
                    m.open_settings(SettingsTab::Ai);
                }
            }),
        )
    });
    if let Some(ui) = engine_ui.clone() {
        let footer_open = model.sidebar.engine_menu.clone();
        screens.engine_footer = Some(Rc::new(move || engine_footer(&ui, footer_open.binding())));
    }
    let deps = SettingsDeps {
        host: Rc::new(ShellSettings(Rc::downgrade(model))),
        login_item: Arc::new(SystemLoginItem),
        speech: model.services.speech.clone(),
        ai_cards: engine_ui.map(|ui| Rc::new(move || engine_settings_section(&ui)) as Rc<dyn Fn() -> Vec<Vec<crate::ui::settings::chrome::CardItem>>>),
    };
    screens.settings = Some(Rc::new(move |tab| settings_view(&deps, tab)));
    screens.titlebar_editor = Some(Rc::new(move || outline_toggle_button(&editor)));
    // Built on first show only (onboarded users never pay for it), then kept: its state survives renders.
    if model.services.engines.is_some() && model.services.speech.is_some() {
        let (w, slot) = (Rc::downgrade(model), Rc::new(RefCell::new(None::<View>)));
        screens.onboarding = Some(Rc::new(move || {
            if let Some(v) = slot.borrow().clone() {
                return v;
            }
            let v = w.upgrade().and_then(|m| install_onboarding(&m)).unwrap_or_else(|| EmptyView::new().into_view());
            *slot.borrow_mut() = Some(v.clone());
            v
        }));
    }
    let facts = WhatsNewFacts {
        whisper_freed_bytes: report.and_then(migrations::Report::whisper_freed_bytes),
        had_deepseek_key: report
            .is_some_and(|r| r.m7_secrets.iter().any(|(a, has)| a == sage_core::secrets::DEEPSEEK_KEY_ACCOUNT && *has)),
        engine_label: String::new(),
        engine_local: true,
    };
    let wm = Rc::downgrade(model);
    screens.whats_new = Some(Rc::new(move || wm.upgrade().and_then(|m| whats_new_view(&m, &facts))));
    // M9 plan without an updater (dev flavor): the shell shows the showcase itself; with the updater on,
    // it emits the same `WhatsNew` once started.
    let updater_on = crate::updater::config(
        kit_platform::identity::get(),
        crate::flavor::FLAVOR,
        kit_updater::feed_from_env(crate::updater::FEED_ENV),
    )
    .is_some();
    if !updater_on && report.is_some_and(|r| r.m9 == kit_updater::WhatsNewPlan::Showcase) {
        model.whats_new.set(Some(kit_updater::WhatsNew { version: sage_core::APP_VERSION.to_owned(), body: String::new(), showcase: true }));
    }
    drop(screens);
    wired
}

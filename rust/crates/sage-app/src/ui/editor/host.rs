//! `EditorHost` (ARCHITECTURE §6.12): one per window. Owns the ONE shared CodeMirror `WKWebView`
//! (created at launch behind onboarding/loading, off the render path over two run-loop turns —
//! Ember 2.0's `web_editor.rs` technique — and never recreated: note switches, chat and Settings
//! only re-parent it), the bridge, the note session (saves/switch/reconcile), inline AI, the link
//! panel and the outline rail. `EditorView.swift` + `WebEditorView.swift` Coordinator.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use kit_ui::appkit::WebViewConfig;
use kit_ui::prelude::*;
use sage_ai::{Agent, Attachment};
use sage_core::inline_intent::InlineApply;
use sage_core::localization::{self, Key, t};
use sage_core::settings::Settings;
use sage_design::prelude::ThemePalette;
use sage_vault::{RelPath, Vault};
use serde_json::Value;

use super::bridge::{DocAction, EditorBridge, JsMessage, doc_action};
use super::image_scheme;
use super::inline_ai::{InlineAi, Submit, decide_submit};
use super::io::{AppSched, Sched};
use super::link_insert::{LinkInsertModel, LinkMode};
use super::outline::Outline;
use super::session::{EditorSession, SessionEvent};

/// Services the editor uses besides the vault.
#[derive(Clone, Default)]
pub struct EditorDeps {
    /// Inline AI (⌘J). None → the pill does nothing (no engine wired yet).
    pub agent: Option<Agent>,
}

/// What the editor asks the app to do. Every field defaults to a no-op.
#[derive(Clone)]
pub struct EditorCallbacks {
    /// A note link was clicked (`openLink` resolved to a note inside the vault).
    pub on_open_note: Rc<dyn Fn(RelPath)>,
    /// ⌘L / «В чат» / slash «Спросить в чате»: open the chat with this quote (None = no quote, just
    /// open the chat for the note with the composer focused).
    pub on_ask_chat: Rc<dyn Fn(Option<Attachment>)>,
    /// The editor selection changed (60 ms JS debounce).
    pub on_selection: Rc<dyn Fn(String)>,
    pub on_new_note: Rc<dyn Fn()>,
    pub on_open_folder: Rc<dyn Fn()>,
    /// A save landed on disk (`sage.local.edit` → git on-change sync).
    pub on_local_edit: Rc<dyn Fn()>,
}

impl Default for EditorCallbacks {
    fn default() -> Self {
        EditorCallbacks {
            on_open_note: Rc::new(|_| {}),
            on_ask_chat: Rc::new(|_| {}),
            on_selection: Rc::new(|_| {}),
            on_new_note: Rc::new(|| {}),
            on_open_folder: Rc::new(|| {}),
            on_local_edit: Rc::new(|| {}),
        }
    }
}

/// Initial preference values (the app reads them from `Settings`; previews pin them).
#[derive(Clone, Copy, Debug)]
pub(crate) struct EditorInit {
    pub outline_open: bool,
    pub outline_width: f64,
    pub spellcheck: bool,
}

/// Main-thread cost of the last note switch (bench / QA probe).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SwitchStats {
    /// Sum of the main-thread slices (open call + pending-doc reply + load completion), ms.
    pub main_ms: f64,
    /// `open()` → the new document pushed into the web view, ms.
    pub pushed_ms: f64,
}

thread_local! {
    static HOSTS: RefCell<HashMap<u64, Weak<Inner>>> = RefCell::new(HashMap::new());
}
static NEXT_HOST: AtomicU64 = AtomicU64::new(1);

fn with_host(id: u64, f: impl FnOnce(&Rc<Inner>)) {
    let h = HOSTS.with(|m| m.borrow().get(&id).and_then(Weak::upgrade));
    if let Some(h) = h {
        f(&h);
    }
}

/// Fields of the link panel (`EditorView.LinkField`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LinkField {
    Text,
    Url,
    Query,
}

pub(crate) struct Ui {
    pub ready_shown: bool,
    /// On screen (not covered by chat/Settings).
    pub visible: bool,
    pub vault_has_notes: bool,
    pub apply_pending: bool,
    pub saved_had_selection: bool,
    pub show_applied: bool,
    pub ai_focused: State<bool>,
    /// `@FocusState linkFocus` of the link panel.
    pub link_focus: State<Option<LinkField>>,
    pub answer_height: f64,
    pub link: Option<LinkInsertModel>,
    pub link_open: bool,
    pub outline_open: bool,
    pub outline_width: f64,
}

pub(crate) struct Inner {
    id: u64,
    me: Weak<Inner>,
    pub(crate) bridge: Rc<EditorBridge>,
    pub(crate) session: RefCell<Option<Rc<EditorSession>>>,
    sched: Rc<dyn Sched>,
    vault: RefCell<Option<Vault>>,
    vault_root: Rc<RefCell<Option<PathBuf>>>,
    web: RefCell<Option<Rc<WebViewController>>>,
    web_loaded: Cell<bool>,
    timers: RefCell<Vec<Timer>>,
    pub(crate) inline: Rc<RefCell<InlineAi>>,
    pub(crate) ui: RefCell<Ui>,
    pub(crate) outline: RefCell<Arc<Outline>>,
    outline_in_flight: Cell<bool>,
    theme_json: RefCell<String>,
    spellcheck: Cell<bool>,
    deps: EditorDeps,
    pub(crate) callbacks: EditorCallbacks,
    ready_count: Cell<u32>,
    switch_t0: Cell<Option<Instant>>,
    switch_main: Cell<f64>,
    last_switch: Cell<Option<SwitchStats>>,
    doc_msg_max: Cell<f64>,
    applied_timer: RefCell<Option<Timer>>,
    focus_timer: RefCell<Option<Timer>>,
    /// `flush_all`'s 1 s guard (owned here so it outlives a dropped JS completion).
    quit_guard: RefCell<Option<Timer>>,
}

/// One editor per window (cheap `Rc` handle).
#[derive(Clone)]
pub struct EditorHost(pub(crate) Rc<Inner>);

impl EditorHost {
    /// Creates the host and schedules the web view creation (pre-warm) over the next two run-loop
    /// turns — call it at launch, behind onboarding/loading.
    pub fn new(deps: EditorDeps, callbacks: EditorCallbacks) -> EditorHost {
        let sched: Rc<dyn Sched> = Rc::new(AppSched);
        let init = EditorInit { outline_open: Settings.outline_open(), outline_width: Settings.outline_width(), spellcheck: Settings.spellcheck() };
        let host = EditorHost::with_sched(deps, callbacks, sched, init);
        host.prewarm();
        host
    }

    pub(crate) fn with_sched(deps: EditorDeps, callbacks: EditorCallbacks, sched: Rc<dyn Sched>, init: EditorInit) -> EditorHost {
        let id = NEXT_HOST.fetch_add(1, Ordering::Relaxed);
        let inline = InlineAi::new(sched.clone());
        let inner = Rc::new_cyclic(|me: &Weak<Inner>| Inner {
            id,
            me: me.clone(),
            bridge: Rc::new(EditorBridge::new()),
            session: RefCell::new(None),
            sched,
            vault: RefCell::new(None),
            vault_root: Rc::new(RefCell::new(None)),
            web: RefCell::new(None),
            web_loaded: Cell::new(false),
            timers: RefCell::new(Vec::new()),
            inline,
            ui: RefCell::new(Ui {
                ready_shown: false,
                visible: true,
                vault_has_notes: false,
                apply_pending: false,
                saved_had_selection: false,
                show_applied: false,
                ai_focused: State::new(false),
                link_focus: State::new(None),
                answer_height: 0.0,
                link: None,
                link_open: false,
                outline_open: init.outline_open,
                outline_width: init.outline_width,
            }),
            outline: RefCell::new(Arc::new(Outline::default())),
            outline_in_flight: Cell::new(false),
            theme_json: RefCell::new(String::new()),
            spellcheck: Cell::new(init.spellcheck),
            deps,
            callbacks,
            ready_count: Cell::new(0),
            switch_t0: Cell::new(None),
            switch_main: Cell::new(0.0),
            last_switch: Cell::new(None),
            doc_msg_max: Cell::new(0.0),
            applied_timer: RefCell::new(None),
            focus_timer: RefCell::new(None),
            quit_guard: RefCell::new(None),
        });
        HOSTS.with(|m| m.borrow_mut().insert(id, Rc::downgrade(&inner)));
        let w = Rc::downgrade(&inner);
        inner.inline.borrow_mut().set_on_change(Rc::new(move || {
            if let Some(h) = w.upgrade() {
                h.inline_changed();
            }
        }));
        EditorHost(inner)
    }

    // MARK: - the shared web view (pre-warm, off the render path)

    fn prewarm(&self) {
        let w = Rc::downgrade(&self.0);
        let t = Timer::once(0.0, move || {
            let Some(h) = w.upgrade() else { return };
            h.create_web_view();
            let w2 = Rc::downgrade(&h);
            let t2 = Timer::once(0.0, move || {
                if let Some(h) = w2.upgrade() {
                    h.load_web_view();
                }
            });
            h.timers.borrow_mut().push(t2);
        });
        self.0.timers.borrow_mut().push(t);
    }

    /// The `WKWebView` (bench/tests; `None` until the first pre-warm turn ran).
    pub fn web_controller(&self) -> Option<Rc<WebViewController>> {
        self.0.web.borrow().clone()
    }

    /// Identity of the shared web view (stable for the window's lifetime; tests).
    pub fn web_instance_id(&self) -> Option<usize> {
        self.0.web.borrow().as_ref().map(|w| w.ns_view() as *const _ as usize)
    }

    /// How many times the editor page announced `ready` (1 = never reloaded).
    pub fn ready_count(&self) -> u32 {
        self.0.ready_count.get()
    }

    pub fn is_ready(&self) -> bool {
        self.0.bridge.is_ready()
    }

    /// The note whose text the editor holds (`None` while an open is still loading) — QA/tests.
    pub fn loaded(&self) -> Option<RelPath> {
        self.0.session.borrow().as_ref().and_then(|s| s.loaded())
    }

    /// Rust's copy of the loaded note's text (trails typing by the JS debounce, ≤ 1 s) — QA/tests.
    pub fn text(&self) -> Option<String> {
        let s = self.0.session.borrow().clone()?;
        s.loaded().is_some().then(|| s.text().to_owned())
    }

    pub fn last_switch_stats(&self) -> Option<SwitchStats> {
        self.0.last_switch.get()
    }

    // MARK: - contract (§6.12)

    /// Vault switch: flushes the open note, drops it and the inline sessions; the web view stays.
    pub fn set_vault(&self, vault: Option<Vault>) {
        let h = &self.0;
        h.flush_save();
        h.inline.borrow_mut().reset();
        h.bridge.begin_switch();
        *h.vault_root.borrow_mut() = vault.as_ref().map(|v| v.root().to_path_buf());
        let session = vault.clone().map(|v| {
            let s = EditorSession::new(Arc::new(v), h.sched.clone());
            let w = h.me.clone();
            s.set_listener(Rc::new(move |e| {
                if let Some(h) = w.upgrade() {
                    h.on_session(e);
                }
            }));
            s
        });
        *h.vault.borrow_mut() = vault;
        *h.session.borrow_mut() = session;
        *h.outline.borrow_mut() = Arc::new(Outline::default());
        h.bridge.set_doc("");
        invalidate();
    }

    /// The editor is on screen (false while chat or Settings covers it). Hidden → the skeleton, ⌘J pill and AI
    /// cards are not rendered, so their repeat-forever animations stop; the web view stays mounted and warm.
    pub fn set_visible(&self, on: bool) {
        let changed = {
            let mut ui = self.0.ui.borrow_mut();
            std::mem::replace(&mut ui.visible, on) != on
        };
        if changed {
            invalidate();
        }
    }

    pub fn set_vault_has_notes(&self, on: bool) {
        let changed = {
            let mut ui = self.0.ui.borrow_mut();
            std::mem::replace(&mut ui.vault_has_notes, on) != on
        };
        if changed {
            invalidate();
        }
    }

    /// Open a note (None = no selection): flushes the current one synchronously, bumps the epoch,
    /// pulls the unsent JS tail, loads the new note on the worker and pushes `sageSetDoc`.
    pub fn open(&self, note: Option<RelPath>) {
        self.0.open(note);
    }

    /// The note requested last (`fileURL`).
    pub fn current(&self) -> Option<RelPath> {
        self.0.session.borrow().as_ref().and_then(|s| s.target())
    }

    /// Synchronous flush of what Rust has (switch/rename/git sync/vault change).
    pub fn flush_save(&self) {
        self.0.flush_save();
    }

    /// Quit: pull the JS debounce tail (≤ 1 s of typing), then flush; `done` runs exactly once, after the
    /// write — or after 1 s if the web view never answers. Use with `TerminateReply::Later`.
    pub fn flush_all(&self, done: impl FnOnce() + 'static) {
        let h = self.0.clone();
        let done = Rc::new(RefCell::new(Some(Box::new(done) as Box<dyn FnOnce()>)));
        // The guard is owned by the host, not by the JS completion: WebKit may release that completion
        // without calling it (deleted note, content process gone), which used to cancel the guard and leave
        // `applicationShouldTerminate` unanswered (live QA S2 `did-not-quit`). Timers run in common modes,
        // so it also fires inside the reply-later terminate loop.
        let (d2, w) = (done.clone(), Rc::downgrade(&h));
        *h.quit_guard.borrow_mut() = Some(Timer::once(1.0, move || {
            // The fired one-shot stays in the slot (dropping it from inside its own callback would free this
            // closure mid-call); the JS reply or the next `flush_all` clears it.
            if let Some(h) = w.upgrade() {
                h.flush_save();
            }
            if let Some(f) = d2.borrow_mut().take() {
                f();
            }
        }));
        h.bridge.clone().take_pending_doc(move |latest| {
            h.quit_guard.borrow_mut().take();
            let Some(f) = done.borrow_mut().take() else { return }; // the guard already answered
            if let (Some(t), Some(s)) = (latest, h.session.borrow().clone()) {
                s.adopt_web_text(t);
            }
            h.flush_save();
            f();
        });
    }

    /// `VaultEvent::NoteChangedOnDisk` (and AI changes to the open note): reload it only without
    /// unsaved edits (1.1.0 reconcile).
    pub fn on_external_change(&self, p: &RelPath) {
        let s = self.0.session.borrow().clone();
        if let Some(s) = s
            && s.loaded().as_ref() == Some(p)
        {
            s.reconcile_external();
        }
    }

    pub fn git_sync_began(&self) {
        if let Some(s) = self.0.session.borrow().clone() {
            s.git_sync_began();
        }
    }

    /// End of a git sync: writes a deferred save, else reconciles with what the pull brought.
    pub fn git_sync_ended(&self) {
        if let Some(s) = self.0.session.borrow().clone()
            && !s.git_sync_ended()
        {
            s.reconcile_external();
        }
    }

    /// `sage.gen.spell` — applied to the editor content (2.0 fix: 1.1.0 ignored it).
    pub fn set_spellcheck(&self, on: bool) {
        self.0.spellcheck.set(on);
        self.0.bridge.set_spellcheck(on);
    }

    pub fn spellcheck(&self) -> bool {
        self.0.spellcheck.get()
    }

    pub fn set_theme(&self, p: &ThemePalette) {
        let json = theme_json(p);
        if *self.0.theme_json.borrow() != json {
            self.0.bridge.set_theme(&json);
            *self.0.theme_json.borrow_mut() = json;
        }
    }

    /// Re-send the in-web labels after a language change.
    pub fn refresh_strings(&self) {
        self.0.bridge.set_strings(&strings_json());
    }

    /// ⌘J from the menu (`invokeInlineAI`).
    pub fn invoke_inline_ai(&self) {
        if self.current().is_some() {
            self.0.open_ai();
        }
    }

    /// ⌘L from the menu: same as the editor key binding / «В чат».
    pub fn ask_in_chat(&self) {
        if self.current().is_some() {
            self.0.bridge.ask_chat();
        }
    }

    pub fn insert_ai_result(&self, text: &str) {
        self.0.bridge.insert_at_cursor(text);
    }

    pub fn outline(&self) -> Arc<Outline> {
        self.0.outline.borrow().clone()
    }

    pub fn outline_open(&self) -> bool {
        self.0.ui.borrow().outline_open
    }

    /// The outline rail toggle (`sage.outline.open`).
    pub fn toggle_outline(&self) {
        let on = {
            let mut ui = self.0.ui.borrow_mut();
            ui.outline_open = !ui.outline_open;
            ui.outline_open
        };
        Settings.set_outline_open(on);
        if on {
            self.0.refresh_outline();
        }
        invalidate();
    }

    pub fn focus(&self) {
        if let Some(w) = self.0.web.borrow().as_ref() {
            w.focus();
        }
        self.0.bridge.focus();
    }

    /// The editor screen (empty states, web view, overlays, outline rail).
    pub fn view(&self) -> View {
        super::view::editor_view(self.0.clone())
    }

    /// Longest Rust-side handling of one `doc` message since the last reset, ms (bench).
    pub fn doc_message_ms_max(&self) -> f64 {
        self.0.doc_msg_max.get()
    }

    pub fn reset_doc_message_stats(&self) {
        self.0.doc_msg_max.set(0.0);
    }
}

impl Inner {
    fn create_web_view(self: &Rc<Self>) {
        if self.web.borrow().is_some() {
            return;
        }
        let w = self.me.clone();
        let cfg = WebViewConfig {
            scheme_handlers: vec![(image_scheme::SCHEME.to_owned(), image_scheme::handler(self.vault_root.clone()))],
            ..WebViewConfig::default()
        };
        let web = Rc::new(WebViewController::new(cfg, move |_name, body| {
            if let Some(h) = w.upgrade() {
                h.did_receive(body);
            }
        }));
        let w = self.me.clone();
        web.on_did_finish(move || {
            // `webView(_:didFinish:)`: fallback readiness 0.4 s later.
            let wt = w.clone();
            let t = Timer::once(0.4, move || {
                if let Some(h) = wt.upgrade()
                    && !h.bridge.is_ready()
                {
                    h.became_ready();
                }
            });
            if let Some(h) = w.upgrade() {
                h.timers.borrow_mut().push(t);
            }
        });
        self.bridge.set_target(web.clone());
        *self.web.borrow_mut() = Some(web);
        invalidate();
    }

    fn load_web_view(&self) {
        if self.web_loaded.get() {
            return;
        }
        let web = self.web.borrow().clone();
        if let (Some(web), Some(index)) = (web, editor_index_path())
            && let Some(dir) = index.parent()
        {
            web.load_file_url(&index, dir);
            self.web_loaded.set(true);
        }
    }

    pub(crate) fn web(&self) -> Option<Rc<WebViewController>> {
        self.web.borrow().clone()
    }

    fn session(&self) -> Option<Rc<EditorSession>> {
        self.session.borrow().clone()
    }

    fn flush_save(&self) {
        if let Some(s) = self.session() {
            s.flush_save();
        }
    }

    fn open(self: &Rc<Self>, note: Option<RelPath>) {
        let t0 = Instant::now();
        let Some(s) = self.session() else { return };
        if s.target() == note {
            return;
        }
        {
            let mut ui = self.ui.borrow_mut();
            ui.apply_pending = false;
            ui.link_open = false;
            ui.link = None;
        }
        self.bridge.clear_mark();
        self.bridge.begin_switch();
        self.switch_t0.set(Some(t0));
        self.switch_main.set(0.0);
        let h = self.clone();
        self.bridge.clone().take_pending_doc(move |latest| {
            let t = Instant::now();
            if let Some(text) = latest {
                s.adopt_web_text(text);
            }
            let path = note.as_ref().map(|n| n.as_str().to_owned());
            s.switch_to(note);
            h.inline.borrow_mut().switch_note(path);
            h.switch_main.set(h.switch_main.get() + t.elapsed().as_secs_f64() * 1000.0);
        });
        // Covers a synchronous reply too (web view not ready): it ran inside this call.
        self.switch_main.set(t0.elapsed().as_secs_f64() * 1000.0);
        invalidate();
    }

    fn push_doc(&self, s: &EditorSession) {
        match s.take_prepared_js() {
            Some(js) => self.bridge.set_doc_prepared(js),
            None => self.bridge.set_doc(&s.text()),
        }
        let base = match (self.vault_root.borrow().as_ref(), s.loaded()) {
            (Some(root), Some(p)) => {
                let dir = p.parent().unwrap_or_default();
                if dir.is_root() { root.display().to_string() } else { root.join(dir.as_str()).display().to_string() }
            }
            _ => String::new(),
        };
        self.bridge.set_base_folder(&base);
    }

    fn on_session(self: &Rc<Self>, e: SessionEvent) {
        let Some(s) = self.session() else { return };
        match e {
            SessionEvent::Loaded => {
                let t = Instant::now();
                self.push_doc(&s);
                self.refresh_outline();
                if let Some(t0) = self.switch_t0.take() {
                    let main = self.switch_main.get() + t.elapsed().as_secs_f64() * 1000.0;
                    self.last_switch.set(Some(SwitchStats { main_ms: main, pushed_ms: t0.elapsed().as_secs_f64() * 1000.0 }));
                }
                invalidate();
            }
            SessionEvent::Reloaded | SessionEvent::TextReplaced => {
                self.push_doc(&s);
                self.refresh_outline();
                invalidate();
            }
            SessionEvent::Saved => {
                (self.callbacks.on_local_edit)();
                invalidate();
            }
        }
    }

    // MARK: - JS → Rust (`userContentController(_:didReceive:)`)

    fn did_receive(self: &Rc<Self>, body: Value) {
        match JsMessage::parse(body) {
            JsMessage::Ready => {
                self.ready_count.set(self.ready_count.get() + 1);
                self.became_ready();
                // `onReady`: reveal the editor (skeleton fades out) + localized labels.
                with_animation(Animation::ease_out(0.25), || self.ui.borrow_mut().ready_shown = true);
                invalidate();
            }
            JsMessage::Doc { text, epoch, flush, seq } => {
                let t = Instant::now();
                // `docAction` without copying the (possibly multi-MB) text: same rule, moved String.
                if let (Some(text), true) = (text, epoch == Some(self.bridge.epoch())) {
                    debug_assert!(matches!(doc_action(epoch, self.bridge.epoch(), Some(""), flush), DocAction::Apply { .. }));
                    self.bridge.note_applied_seq(seq);
                    if let Some(s) = self.session() {
                        s.on_editor_text(text);
                        if flush {
                            s.flush_save();
                        }
                        if self.ui.borrow().outline_open {
                            self.refresh_outline();
                        }
                    }
                }
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                if ms > self.doc_msg_max.get() {
                    self.doc_msg_max.set(ms);
                }
            }
            JsMessage::Selection(sel) => {
                self.bridge.set_selected_text(&sel);
                (self.callbacks.on_selection)(sel);
            }
            JsMessage::OpenLink(href) => self.handle_link(href),
            JsMessage::RequestAi { selection } => {
                if let Some(sel) = selection {
                    self.bridge.set_selected_text(&sel);
                }
                self.open_ai();
            }
            JsMessage::RequestLink { .. } => self.open_link_picker(),
            JsMessage::Escape => {
                if self.inline.borrow().cur.bar_open {
                    self.close_ai();
                }
            }
            JsMessage::InsertImage(Some((bytes, ext))) => {
                let Some(s) = self.session() else { return };
                let bridge = self.bridge.clone();
                s.save_asset(
                    bytes,
                    ext,
                    Box::new(move |rel| {
                        if let Some(rel) = rel {
                            bridge.insert_image(&rel);
                            bridge.flush_doc();
                        }
                    }),
                );
            }
            JsMessage::InsertImage(None) | JsMessage::Unknown => {}
            JsMessage::AskChat { text, from_line, to_line } => {
                let note = self.session().and_then(|s| s.loaded());
                let quote = match note {
                    Some(note) if !text.trim().is_empty() => Some(Attachment::Quote { note, lines: (from_line, to_line), text }),
                    _ => None,
                };
                (self.callbacks.on_ask_chat)(quote);
            }
        }
    }

    /// `ready` (or the didFinish fallback): push doc, mode, theme, base, labels, spellcheck.
    fn became_ready(self: &Rc<Self>) {
        self.bridge.mark_ready();
        match self.session() {
            Some(s) => self.push_doc(&s),
            None => self.bridge.set_doc(""),
        }
        self.bridge.set_mode(true);
        let theme = self.theme_json.borrow().clone();
        if !theme.is_empty() {
            self.bridge.set_theme(&theme);
        }
        self.bridge.set_strings(&strings_json());
        self.bridge.set_spellcheck(self.spellcheck.get());
    }

    /// `handleLink`: http/https/mailto → the system; else a note relative to the vault root or the
    /// note's folder (with `.md` appended), else by leaf name anywhere in the vault. Resolution
    /// touches the disk → worker.
    fn handle_link(self: &Rc<Self>, href: String) {
        let Some(root) = self.vault_root.borrow().clone() else {
            if let sage_core::links::LinkTarget::External(u) = sage_core::links::resolve_note_link(&href, std::path::Path::new("/"), None) {
                kit_platform::workspace::open_url(&u);
            }
            return;
        };
        let current = self.session().and_then(|s| s.loaded()).map(|p| root.join(p.as_str()));
        let hop = self.sched.main_sender();
        let id = self.id;
        self.sched.spawn(Box::new(move || {
            let target = sage_core::links::resolve_note_link(&href, &root, current.as_deref());
            hop(Box::new(move || {
                with_host(id, |h| match target {
                    sage_core::links::LinkTarget::External(u) => {
                        kit_platform::workspace::open_url(&u);
                    }
                    sage_core::links::LinkTarget::Note(abs) => {
                        let rel = h.vault.borrow().as_ref().and_then(|v| v.rel(&abs));
                        if let Some(rel) = rel {
                            (h.callbacks.on_open_note)(rel);
                        }
                    }
                    sage_core::links::LinkTarget::NotFound => {}
                })
            }));
        }));
    }

    // MARK: - outline (off main, keyed by text generation)

    fn refresh_outline(self: &Rc<Self>) {
        if !self.ui.borrow().outline_open || self.outline_in_flight.get() {
            return;
        }
        let Some(s) = self.session() else { return };
        let generation = s.generation();
        if self.outline.borrow().generation == generation && generation != 0 {
            return;
        }
        let text: Arc<str> = Arc::from(&*s.text());
        self.outline_in_flight.set(true);
        let hop = self.sched.main_sender();
        let id = self.id;
        self.sched.spawn(Box::new(move || {
            let o = Outline::compute(&text, generation);
            hop(Box::new(move || {
                with_host(id, |h| {
                    h.outline_in_flight.set(false);
                    *h.outline.borrow_mut() = Arc::new(o);
                    invalidate();
                    // Typed meanwhile → one more pass for the newest text.
                    h.refresh_outline();
                })
            }));
        }));
    }

    pub(crate) fn scroll_to_heading(&self, text: &str) {
        self.bridge.scroll_to_heading(text);
    }

    pub(crate) fn set_outline_width(&self, w: f64) {
        self.ui.borrow_mut().outline_width = w;
        Settings.set_outline_width(w);
        invalidate();
    }

    pub(crate) fn modified(&self) -> Option<std::time::SystemTime> {
        self.session().and_then(|s| s.modified())
    }

    pub(crate) fn has_note(&self) -> bool {
        self.session().and_then(|s| s.target()).is_some()
    }

    // MARK: - inline AI (`EditorView.swift:388-485`)

    pub(crate) fn open_ai(self: &Rc<Self>) {
        with_animation(Animation::spring(0.4, 0.72), || {
            let mut m = self.inline.borrow_mut();
            m.last_action = sage_ai::InlineAction::Ask;
            m.cur.bar_open = true;
        });
        self.bridge.mark_selection();
        let focused = self.ui.borrow().ai_focused.clone();
        *self.focus_timer.borrow_mut() = Some(Timer::once(0.05, move || focused.set(true)));
        invalidate();
    }

    pub(crate) fn close_ai(&self) {
        self.bridge.clear_mark();
        {
            let mut ui = self.ui.borrow_mut();
            ui.apply_pending = false;
            ui.answer_height = 0.0;
        }
        with_animation(Animation::spring(0.4, 0.72), || self.inline.borrow_mut().dismiss());
        invalidate();
    }

    pub(crate) fn submit_ai(self: &Rc<Self>) {
        let prompt = self.inline.borrow().cur.prompt.clone();
        let selection = self.bridge.selected_text();
        let has_sel = !selection.is_empty();
        match decide_submit(&prompt, has_sel) {
            Submit::Nothing => {}
            Submit::DeleteSelection => {
                self.ui.borrow_mut().saved_had_selection = true;
                self.bridge.replace_selection("");
                if let Some(s) = self.session() {
                    s.schedule_save();
                }
                self.bridge.clear_mark();
                self.inline.borrow_mut().dismiss();
                self.flash_applied();
            }
            Submit::Run(action) => {
                self.ui.borrow_mut().saved_had_selection = has_sel;
                let Some(agent) = self.deps.agent.clone() else {
                    let mut m = self.inline.borrow_mut();
                    m.cur.error = true;
                    m.cur.prompt.clear();
                    drop(m);
                    invalidate();
                    return;
                };
                self.ui.borrow_mut().apply_pending = true;
                let doc = self.session().map(|s| s.text().to_owned()).unwrap_or_default();
                self.inline.borrow_mut().run(&agent, action, selection, doc, localization::language());
            }
        }
        invalidate();
    }

    /// `.onChange(of: vm.aiStreaming)`: a finished edit-mode run is applied to the document.
    fn inline_changed(self: &Rc<Self>) {
        let (streaming, pending) = (self.inline.borrow().cur.streaming, self.ui.borrow().apply_pending);
        if !streaming && pending {
            self.finish_ai();
        }
        invalidate();
    }

    fn finish_ai(self: &Rc<Self>) {
        self.ui.borrow_mut().apply_pending = false;
        let (error, mode, result) = {
            let m = self.inline.borrow();
            (m.cur.error, m.apply_mode, m.cur.result.clone())
        };
        if error || mode != InlineApply::Edit {
            return;
        }
        if self.ui.borrow().saved_had_selection {
            self.bridge.replace_selection(&result);
        } else if !result.trim().is_empty() {
            self.bridge.insert_at_cursor(&result);
        } else {
            self.inline.borrow_mut().dismiss();
            return;
        }
        if let Some(s) = self.session() {
            s.schedule_save();
        }
        self.bridge.clear_mark();
        self.inline.borrow_mut().dismiss();
        self.flash_applied();
    }

    fn flash_applied(self: &Rc<Self>) {
        with_animation(Animation::spring(0.3, 0.8), || self.ui.borrow_mut().show_applied = true);
        let w = self.me.clone();
        *self.applied_timer.borrow_mut() = Some(Timer::once(1.6, move || {
            if let Some(h) = w.upgrade() {
                with_animation(Animation::ease_out(0.35), || h.ui.borrow_mut().show_applied = false);
                invalidate();
            }
        }));
        invalidate();
    }

    // MARK: - link insert panel (`EditorView.swift:224-345`)

    pub(crate) fn open_link_picker(self: &Rc<Self>) {
        let current = self.session().and_then(|s| s.target());
        let mut model = LinkInsertModel::new(&self.bridge.selected_text(), current);
        let notes = self.vault.borrow().as_ref().map(|v| v.all_markdown_files(&RelPath::root())).unwrap_or_default();
        model.load(notes);
        // `onAppear` + 0.06 s: focus «Текст» when it is empty, else the URL / search field.
        let focus = if model.text.trim().is_empty() {
            LinkField::Text
        } else if model.mode == LinkMode::Url {
            LinkField::Url
        } else {
            LinkField::Query
        };
        let target = {
            let mut ui = self.ui.borrow_mut();
            ui.link = Some(model);
            ui.link_focus.clone()
        };
        with_animation(Animation::ease_out(0.18), || self.ui.borrow_mut().link_open = true);
        *self.focus_timer.borrow_mut() = Some(Timer::once(0.06, move || target.set(Some(focus))));
        invalidate();
    }

    pub(crate) fn close_link_picker(&self) {
        let mut ui = self.ui.borrow_mut();
        ui.link_open = false;
        ui.link = None;
        drop(ui);
        invalidate();
    }

    pub(crate) fn insert_link_text(&self, text: &str) {
        self.bridge.insert_text(text);
        self.close_link_picker();
    }

    /// Enter in the panel: URL mode → add when the URL is not empty; note mode → the first hit, else
    /// create the suggested note.
    pub(crate) fn submit_link(self: &Rc<Self>) {
        let action = {
            let ui = self.ui.borrow();
            let Some(m) = ui.link.as_ref() else { return };
            match m.mode {
                LinkMode::Url => m.can_add_url().then(|| Ok(m.build_url_link())),
                LinkMode::Note => match m.filtered_notes().first() {
                    Some(hit) => Some(Ok(m.note_link(&hit.path))),
                    None => m.create_suggestion().map(Err),
                },
            }
        };
        match action {
            Some(Ok(link)) => self.insert_link_text(&link),
            Some(Err(_)) => self.create_and_link(),
            None => {}
        }
    }

    /// «Создать заметку «q»»: creates `# q\n` next to the current note (worker), then inserts the link.
    pub(crate) fn create_and_link(self: &Rc<Self>) {
        let target = self.ui.borrow().link.as_ref().and_then(LinkInsertModel::create_target);
        let (Some((folder, name, content)), Some(vault)) = (target, self.vault.borrow().clone()) else { return };
        let hop = self.sched.main_sender();
        let id = self.id;
        self.sched.spawn(Box::new(move || {
            let created = vault.create_note_with(&folder, &name, &content).ok();
            hop(Box::new(move || {
                with_host(id, |h| {
                    let Some(p) = created else { return };
                    let link = h.ui.borrow_mut().link.as_mut().map(|m| m.created(p));
                    if let Some(link) = link {
                        h.insert_link_text(&link);
                    }
                })
            }));
        }));
    }

}

/// Release builds only load the editor shipped in the signed bundle.
pub fn editor_index_path() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(res) = kit_ui::font::bundle_resources_dir() {
        candidates.push(res.join("editor/index.html"));
    }
    #[cfg(not(feature = "prod"))]
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/editor/index.html"));
    candidates.into_iter().find(|p| p.is_file()).and_then(|p| p.canonicalize().ok())
}

/// `WebEditorView.themeJSON`: the 11 CSS vars of the bundle from the palette (`rgba(r,g,b,a)` with
/// truncated 0–255 channels and 3-digit alpha, like Swift's `String(format:)`).
pub fn theme_json(p: &ThemePalette) -> String {
    let scheme = p.scheme();
    let rgba = |c: Color| {
        let [r, g, b, a] = c.resolve(scheme);
        format!("rgba({},{},{},{:.3})", (r * 255.0) as i64, (g * 255.0) as i64, (b * 255.0) as i64, a)
    };
    let vars = [
        ("--bg", p.bg),
        ("--bg1", p.bg1),
        ("--bg2", p.bg2),
        ("--bg3", p.bg3),
        ("--bd", p.bd),
        ("--bd2", p.bd2),
        ("--tx", p.tx),
        ("--tx2", p.tx2),
        ("--tx3", p.tx3),
        ("--ac", p.ac),
        ("--acs", p.acs),
    ];
    let map: serde_json::Map<String, Value> = vars.into_iter().map(|(k, c)| (k.to_owned(), Value::String(rgba(c)))).collect();
    Value::Object(map).to_string()
}

/// `slashStringsJSON` + 2.0 labels: slash menu, «В чат», «Спросить в чате», «Свойства».
pub fn strings_json() -> String {
    let pairs: [(&str, Key); 16] = [
        ("blkText", Key::SlashBlkText),
        ("blkH1", Key::SlashBlkH1),
        ("blkH2", Key::SlashBlkH2),
        ("blkH3", Key::SlashBlkH3),
        ("blkBullet", Key::SlashBlkBullet),
        ("blkNumbered", Key::SlashBlkNumbered),
        ("blkCheck", Key::SlashBlkCheck),
        ("blkQuote", Key::SlashBlkQuote),
        ("blkTable", Key::SlashBlkTable),
        ("blkCode", Key::SlashBlkCode),
        ("blkDivider", Key::SlashBlkDivider),
        ("blkLink", Key::SlashBlkLink),
        ("tableColumn", Key::SlashTableColumn),
        ("blkAskChat", Key::SlashBlkAskChat),
        ("toChat", Key::EditorToChat),
        ("fmProps", Key::EditorProperties),
    ];
    let map: serde_json::Map<String, Value> = pairs.into_iter().map(|(k, key)| (k.to_owned(), Value::String(t(key).to_owned()))).collect();
    Value::Object(map).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sage_core::localization::{AppLanguage, tr};
    use sage_design::prelude::AccentPreset;

    #[test]
    fn theme_json_has_all_editor_vars() {
        for p in [ThemePalette::dark(AccentPreset::GREEN), ThemePalette::light(AccentPreset::GREEN)] {
            let v: serde_json::Map<String, Value> = serde_json::from_str(&theme_json(&p)).unwrap();
            for key in ["--bg", "--bg1", "--bg2", "--bg3", "--bd", "--bd2", "--tx", "--tx2", "--tx3", "--ac", "--acs"] {
                let s = v.get(key).and_then(Value::as_str).unwrap_or_else(|| panic!("missing {key}"));
                assert!(s.starts_with("rgba(") && s.ends_with(')'), "{key}: {s}");
            }
        }
        let dark: Value = serde_json::from_str(&theme_json(&ThemePalette::dark(AccentPreset::GREEN))).unwrap();
        assert_eq!(dark["--bg"], "rgba(8,9,10,1.000)");
    }

    #[test]
    fn strings_json_has_every_bundle_label_and_no_chinese() {
        let v: serde_json::Map<String, Value> = serde_json::from_str(&strings_json()).unwrap();
        for k in ["blkText", "blkH1", "blkTable", "tableColumn", "blkLink", "blkAskChat", "toChat", "fmProps"] {
            assert!(v.get(k).and_then(Value::as_str).is_some_and(|s| !s.is_empty()), "{k}");
        }
        let all = strings_json();
        assert!(!all.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)), "zh strings must be gone");
        assert_eq!(tr(AppLanguage::Ru, Key::EditorToChat), "В чат");
    }
}

//! Narrow interfaces from the shell to the screens other slices own (editor W15, chat W12, settings W17,
//! search W04, onboarding/What's New W18, engine label W10). The shell routes through these, so the router,
//! quit flush and git save guard work (and are tested) independently of how a screen is built; the real
//! adapters are installed by [`crate::wiring`].

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_core::chat_model::ChatContext;
use sage_design::tokens::ThemePalette;
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, Vault};

use super::SettingsTab;

/// The shared editor (`ui::editor::EditorHost`, ARCHITECTURE §6.12).
pub trait EditorPort {
    /// Always-mounted editor view (kept under chat/settings, never reloaded).
    fn view(&self) -> View;
    /// Flushes the current note synchronously, then shows `note` (None = empty / no-selection state).
    fn open(&self, note: Option<RelPath>);
    /// Synchronous save of unsaved text (quit, rename, delete, vault switch, git sync).
    fn flush_save(&self);
    fn on_external_change(&self, p: &RelPath);
    /// Git sync guard: pause debounced saves until [`EditorPort::git_sync_ended`] (≤ 60 s in the editor).
    fn git_sync_began(&self);
    fn git_sync_ended(&self);
    fn set_vault(&self, vault: Option<Vault>);
    fn set_vault_has_notes(&self, has: bool);
    fn set_spellcheck(&self, on: bool);
    fn set_theme(&self, p: &ThemePalette);
    /// ⌘J (AI menu «Ask Sage»).
    fn invoke_inline_ai(&self);
    /// ⌘L «Ask in chat» (same path as the editor key binding / «В чат»).
    fn ask_in_chat(&self);
    /// Quit: pull the JS debounce tail, flush, then `done` (after the write or a 1 s guard).
    fn flush_all(&self, done: Box<dyn FnOnce()>);
    /// UI language changed: strings inside the web view.
    fn refresh_strings(&self);
    /// The editor is the visible view (false while Chat or Settings cover it): its repeat-forever
    /// animations stop while hidden; the web view stays mounted.
    fn set_visible(&self, on: bool);
    // ---- live QA / tests (read-only probes + the user's typing path) ----
    /// The web view announced `ready`.
    fn is_ready(&self) -> bool;
    /// The note whose text the editor holds (`None` while an open is still loading).
    fn loaded(&self) -> Option<RelPath>;
    /// The loaded note's text as Rust last received it (trails typing by the JS debounce).
    fn text(&self) -> Option<String>;
    /// Inserts `text` at the caret like typing (undoable; saved through the normal debounce).
    fn insert_text(&self, text: &str);
}

/// State of the visible chat's last turn (live QA `wait:chat-idle` / `assert-chat` / `assert-last-tool`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatTurn {
    /// An answer of the visible chat is streaming.
    pub running: bool,
    /// Tool name of the last step of the last answer.
    pub last_tool: Option<String>,
    /// Error of the last answer (`AgentError` display), if it ended with one.
    pub error: Option<String>,
    /// Messages in the visible chat.
    pub messages: usize,
}

/// The chat panel (`ui::chat::panel`, specs/06).
pub trait ChatPort {
    fn view(&self) -> View;
    /// 1.x per-context chat (sidebar ✦, nav row, tray «New chat»).
    fn open_for_scope(&self, ctx: ChatContext);
    /// Search «Ask Sage: q» — vault scope, sends immediately (`askVault`).
    fn ask(&self, query: String);
    fn new_chat(&self);
    fn toggle_rail(&self);
    fn focus_rail_search(&self);
    fn set_vault(&self, vault: Option<(Vault, SearchIndex)>);
    /// The chat became the visible view or left it (mark-read, composer focus, coalescing rate).
    fn set_visible(&self, visible: bool);
    /// Notes/folders moved or renamed by the shell (`from` → `to`, vault-relative): a scope inside
    /// one of them follows it.
    fn paths_moved(&self, moves: &[(RelPath, RelPath)]);
    // ---- live QA / tests ----
    /// Sends `text` from the composer of the visible chat (the ↩ path: slash commands included).
    fn send_text(&self, text: String);
    /// The visible chat's last turn.
    fn turn(&self) -> ChatTurn;
}

/// Screen view builders that need nothing but the model (installed once at launch).
#[derive(Clone, Default)]
pub struct Screens {
    /// `SettingsView(tab:)`.
    pub settings: Option<Rc<dyn Fn(&State<SettingsTab>) -> View>>,
    /// Search palette overlay; the closure is called only while `search_open`.
    pub search: Option<Rc<dyn Fn() -> View>>,
    /// Editor controls in the titlebar (outline toggle, W15), shown in the editor with a note open.
    pub titlebar_editor: Option<Rc<dyn Fn() -> View>>,
    /// Onboarding (shown while `sage.onboarded` is false).
    pub onboarding: Option<Rc<dyn Fn() -> View>>,
    /// What's New overlay when one is pending (`None` view = nothing to show).
    pub whats_new: Option<Rc<dyn Fn() -> Option<View>>>,
    /// Sidebar-footer engine label (W10); fallback: the shell's own model-name footer.
    pub engine_footer: Option<Rc<dyn Fn() -> View>>,
}

//! `ChatPanelModel` (ARCHITECTURE §6.15): the main-thread model of the visible chat — session, scope,
//! engine snapshot, context meter, the message list the transcript renders, the running turn, the
//! composer, the confirm dock, popovers and the chats rail.
//!
//! Threads: every agent call that may block (send/regenerate spawn their own worker; undo, insert,
//! session loads, context usage, rail search) runs on a worker and hops back with
//! [`hop`]. Agent events are folded off main by a per-turn [`TurnPipe`] (the runtime's own
//! `MessageFolder`) and delivered to main coalesced at ≤ 30 Hz (`FLUSH_INTERVAL`), so the main thread
//! only swaps in the changed message.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kit_platform::http::CancelToken;
use kit_platform::main_thread::{run_on_main, run_on_main_after};
use kit_ui::prelude::*;
use kit_ui::events::Key as KeyCode;
use sage_ai::engine::{EngineSnapshot, EngineStore};
use sage_ai::events::MessageDelta;
use sage_ai::{
    AgentError, AgentEvent, Agent, AiEngine, Attachment, ContextUsage, ErrorAction, Mention, Message, MessageFolder, MessageId,
    NoteInsert, Role, SessionId, SessionMeta, StoreEvent, TurnHandle, UserInput, WorkspaceState,
};
use sage_core::chat_model::ChatContext;
use sage_core::localization::{self, Key, fill, plural, t};
use sage_core::settings::Settings;
use sage_core::sidebar_prefs::SidebarSort;
use sage_speech::SpeechService;
use sage_tools::{ChangeId, ChangeOp, ChangeRecord, PendingOp, Scope, SortOrder, TurnId};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, Vault};

use crate::ui::chat::composer::{ComposerState, attachments_from};
use crate::ui::chat::mentions::{MAX_MENTIONS, MentionResults, MentionSearcher, mention_label, token_id};
use crate::ui::chat::rail::RailState;
use crate::ui::chat::slash::{self, SlashCommand, SlashSpec};
use crate::ui::chat::transcript::{InsertMode, MessageList};
use crate::ui::voice::VoiceController;

/// Coalescing interval of streamed updates (≤ 30 Hz, ARCHITECTURE §5).
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(33);

/// Callbacks into the app shell (SageShell builds them from `AppModel`). Main thread, except
/// [`ChatHooks::agent_moves`].
#[derive(Clone)]
pub struct ChatHooks {
    pub open_note: Rc<dyn Fn(&RelPath)>,
    pub reveal_in_sidebar: Rc<dyn Fn(&RelPath)>,
    /// Settings tab id: "general" | "ai" | "speech" | "appearance" | "git" | "updates" | "about".
    pub open_settings: Rc<dyn Fn(&'static str)>,
    /// `(text, is_error)`.
    pub show_toast: Rc<dyn Fn(String, bool)>,
    /// Editor «Вставить в заметку» at the caret (`sageInsertAtCursor`); false = no open note.
    pub insert_at_cursor: Rc<dyn Fn(String) -> bool>,
    /// What the user is looking at: (current folder, open note).
    pub location: Rc<dyn Fn() -> (RelPath, Option<RelPath>)>,
    /// One `Sage · AI · …` commit per answer (decision 3: git sync on).
    pub git_commit: Rc<dyn Fn() -> bool>,
    /// Notes the agent changed (tool writes, undo restores, inserts): the editor reloads the open one
    /// (own vault writes are not reported as external changes).
    pub notes_changed: Rc<dyn Fn(&[RelPath])>,
    /// Right before a turn starts (send / regenerate / edit & resend / compact / answer locally): the
    /// shell flushes the editor so disk == editor text.
    pub before_send: Rc<dyn Fn()>,
    /// Window-level overlays have priority over Esc (which may stop an
    /// active answer) and the rail shortcuts, regardless of monitor order.
    pub shell_overlay_open: Rc<dyn Fn() -> bool>,
    /// Agent moves/renames of notes and folders (tool calls and undos of them), reported IN ORDER from
    /// the thread doing the vault op (`Send`): [`AgentMove::Began`] before the vault changes — so the
    /// shell's hop lands ahead of the vault's own tree event — then one `Finished` with the old→new
    /// pairs that applied. The shell keeps the open note, chat scopes and stored chats on the new paths.
    pub agent_moves: Arc<dyn Fn(AgentMove) + Send + Sync>,
}

/// See [`ChatHooks::agent_moves`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentMove {
    Began,
    /// Old→new pairs of one step (disjoint; empty = declined, failed, cancelled or awaiting a confirm).
    Finished(Vec<(RelPath, RelPath)>),
}

impl Default for ChatHooks {
    fn default() -> ChatHooks {
        ChatHooks {
            open_note: Rc::new(|_| {}),
            reveal_in_sidebar: Rc::new(|_| {}),
            open_settings: Rc::new(|_| {}),
            show_toast: Rc::new(|_, _| {}),
            insert_at_cursor: Rc::new(|_| false),
            location: Rc::new(|| (RelPath::root(), None)),
            git_commit: Rc::new(|| false),
            notes_changed: Rc::new(|_| {}),
            before_send: Rc::new(|| {}),
            shell_overlay_open: Rc::new(|| false),
            agent_moves: Arc::new(|_| {}),
        }
    }
}

/// Service handles the panel works with.
#[derive(Clone)]
pub struct ChatServices {
    pub agent: Agent,
    pub engines: EngineStore,
    pub vault: Vault,
    pub index: SearchIndex,
    /// None = dictation unavailable in this build/test.
    pub speech: Option<SpeechService>,
    pub hooks: ChatHooks,
}

pub type ChatPanelHandle = Rc<RefCell<ChatPanelModel>>;

/// The confirm dock above the composer (specs/06 §4.4) and the other bars that share its place.
#[derive(Clone, Debug, PartialEq)]
pub enum Dock {
    /// A destructive/bulk tool call waits (`ConfirmRequired`).
    Confirm { session: SessionId, id: String, op: PendingOp },
    /// «Отменить изменения прошлого ответа?» before regenerate / edit & resend.
    UndoPrevious { turns: Vec<TurnId>, notes: usize, then: AfterUndo },
    /// «Удалить чат …?» (header ⋯ / rail row).
    DeleteChat { id: SessionId, title: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum AfterUndo {
    Regenerate(Option<AiEngine>),
    Resend { msg: MessageId, text: String },
}

/// The popover above the composer (in-tree, so it works in parked windows).
#[derive(Clone, Debug, PartialEq)]
pub enum Popover {
    /// `@query` typed in the field.
    Mention { query: String, results: MentionResults, selected: usize },
    /// `/query` at the start of the field.
    Slash { query: String, items: Vec<SlashSpec>, selected: usize },
    /// Scope picker (chip click, `/область`): recent folders, filtered by `scope_query`.
    Scope { folders: Vec<RelPath>, selected: usize },
    /// Header ⋯ menu.
    HeaderMenu,
}

/// What a key press in the composer turned into (performed by the view outside the model borrow,
/// because composer controller calls re-enter the field's binding).
#[derive(Clone, Debug, PartialEq)]
pub enum KeyOutcome {
    Ignored,
    Handled,
    /// Replace `chars` characters before the caret with this mention token.
    InsertMention { chars: usize, token: Token },
}

/// Turn bookkeeping per chat (streaming continues when the user switches chats, specs/06 §3.3).
struct TurnSlot {
    handle: TurnHandle,
    pipe: Arc<TurnPipe>,
    answer: MessageId,
    /// Still streaming (false after Done/Error: kept for «Ответить локально»).
    live: bool,
}

/// One panel = one visible chat.
pub struct ChatPanelModel {
    // ---- contract (ARCHITECTURE §6.15) ----
    pub session: SessionId,
    pub scope: Scope,
    pub engine: EngineSnapshot,
    pub context_usage: ContextUsage,
    pub messages: Rc<RefCell<MessageList>>,
    pub running: Option<TurnHandle>,
    pub composer: ComposerState,
    // ---- panel state ----
    pub(crate) id: u64,
    pub(crate) svc: ChatServices,
    /// The session exists in the store (a new chat is created on its first message).
    pub persisted: bool,
    pub title: String,
    /// Scope follows the open note/folder until the user picks one (× / picker / per-context ask).
    pub scope_auto: bool,
    pub editing: Option<MessageId>,
    pub dock: Option<Dock>,
    pub popover: Option<Popover>,
    /// The @-popover hangs under the typed `@` (concept B): x of the `@` in host coordinates when it opened.
    pub popover_anchor: Option<f64>,
    /// Reduce Motion for the panel's slides/fades (rail, dock, popovers, voice overlay); `None` =
    /// the system setting (read per render).
    pub reduce_motion: Option<bool>,
    pub rail: RailState,
    pub visible: bool,
    pub drop_hover: bool,
    pub mic_available: bool,
    pub(crate) voice: Option<Rc<VoiceController>>,
    pub(crate) ctl: ComposerController,
    /// `.focused` of the composer field.
    pub composer_focus: State<bool>,
    /// Header model chip popover (`/модель`).
    pub model_menu_open: State<bool>,
    /// Scope picker search text.
    pub scope_query: State<String>,
    /// Inline rename text (header title / rail row).
    pub rename_text: State<String>,
    pub renaming: Option<SessionId>,
    /// Rail row under the pointer (hover actions).
    pub rail_hover: Option<SessionId>,
    /// Bumped when the pending trace node is clicked (re-identifies the dock → it re-appears).
    pub dock_pulse: u64,
    /// Measured height of the composer block (popover placement above it).
    pub composer_height: f64,
    /// Header engine switcher (SageEngines), built once.
    pub engine_ui: crate::ui::engine_switcher::EngineUi,
    turns: HashMap<SessionId, TurnSlot>,
    searcher: MentionSearcher,
    load_generation: u64,
    _subs: Vec<Box<dyn std::any::Any>>,
}

static NEXT_PANEL: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static PANELS: RefCell<HashMap<u64, Weak<RefCell<ChatPanelModel>>>> = RefCell::new(HashMap::new());
}

/// Runs `f` on the main thread with the panel `id` (dropped panels: ignored; a panel borrowed right
/// now: retried on the next run-loop turn).
pub(crate) fn hop(id: u64, f: impl FnOnce(&mut ChatPanelModel) + Send + 'static) {
    run_on_main(move || with_panel(id, f));
}

fn with_panel(id: u64, f: impl FnOnce(&mut ChatPanelModel) + Send + 'static) {
    let Some(rc) = PANELS.with(|p| p.borrow().get(&id).and_then(Weak::upgrade)) else { return };
    let Ok(mut m) = rc.try_borrow_mut() else {
        run_on_main(move || with_panel(id, f));
        return;
    };
    f(&mut m);
}

/// `Rc<RefCell<…>>` callback helper for views: runs `f` with the model borrowed mutably (skipped when
/// the panel is gone or already borrowed — never during a render).
pub fn act(h: &ChatPanelHandle, f: impl Fn(&mut ChatPanelModel) + 'static) -> impl Fn() + 'static {
    let w = Rc::downgrade(h);
    move || {
        if let Some(rc) = w.upgrade() {
            if let Ok(mut m) = rc.try_borrow_mut() {
                f(&mut m);
            }
        }
    }
}

// ---------------------------------------------------------------- turn pipe

/// Folds one turn's `AgentEvent`s off main and coalesces the hops to main.
pub(crate) struct TurnPipe {
    panel: u64,
    session: SessionId,
    st: Mutex<PipeState>,
    /// [`ChatHooks::agent_moves`], called on the agent's worker (never coalesced: order matters).
    moves: Arc<dyn Fn(AgentMove) + Send + Sync>,
}

struct PipeState {
    folder: MessageFolder,
    changed: BTreeSet<usize>,
    dirty: bool,
    scheduled: bool,
    last_flush: Option<Instant>,
    confirms: Vec<(String, PendingOp)>,
    resolved: Vec<String>,
    /// Paths touched by finished tool writes since the last batch.
    paths: Vec<RelPath>,
    /// `Some(None)` = Done, `Some(Some(e))` = Error.
    terminal: Option<Option<AgentError>>,
    /// Move/rename calls the shell currently guards (`Began` sent, `Finished` not yet).
    moves_open: HashSet<String>,
    /// Confirm id → call id of a move/rename waiting for the user (guard released meanwhile).
    moves_confirming: HashMap<String, String>,
}

/// One coalesced batch for main.
pub(crate) struct PipeBatch {
    pub message: Option<(Message, MessageDelta)>,
    pub confirms: Vec<(String, PendingOp)>,
    pub resolved: Vec<String>,
    pub paths: Vec<RelPath>,
    pub terminal: Option<Option<AgentError>>,
}

impl TurnPipe {
    fn new(panel: u64, session: SessionId, moves: Arc<dyn Fn(AgentMove) + Send + Sync>) -> Arc<TurnPipe> {
        Arc::new(TurnPipe {
            panel,
            session,
            st: Mutex::new(PipeState {
                folder: MessageFolder::new(Message::assistant()),
                changed: BTreeSet::new(),
                dirty: false,
                scheduled: false,
                last_flush: None,
                confirms: Vec::new(),
                resolved: Vec::new(),
                paths: Vec::new(),
                terminal: None,
                moves_open: HashSet::new(),
                moves_confirming: HashMap::new(),
            }),
            moves,
        })
    }

    /// The event sink handed to the agent (called on its worker; `Thinking` also synchronously on main).
    fn sink(self: &Arc<Self>) -> sage_ai::EventSink {
        let pipe = self.clone();
        Arc::new(move |ev: AgentEvent| pipe.push(ev))
    }

    fn push(self: &Arc<Self>, ev: AgentEvent) {
        for signal in self.track_moves(&ev) {
            (self.moves)(signal);
        }
        let urgent;
        {
            let mut st = self.st.lock().unwrap();
            match &ev {
                // A (re)run starts: a fresh answer (the «Ответить локально» rerun gets a new message).
                AgentEvent::Thinking => {
                    st.folder = MessageFolder::new(Message::assistant());
                    st.changed.clear();
                    st.terminal = None;
                    st.dirty = true;
                    return; // the panel shows the empty answer itself in the same frame
                }
                AgentEvent::ConfirmRequired { id, op } => st.confirms.push((id.clone(), op.clone())),
                AgentEvent::ConfirmResolved { id, .. } => st.resolved.push(id.clone()),
                AgentEvent::ToolFinished { change: Some(c), .. } => {
                    st.paths.push(c.path.clone());
                    st.paths.extend(c.from.iter().cloned());
                    st.paths.extend(c.also.iter().cloned());
                }
                AgentEvent::Done { .. } => st.terminal = Some(None),
                AgentEvent::Error(e) => st.terminal = Some(Some(e.clone())),
                _ => {}
            }
            if let Some(d) = st.folder.apply(&ev) {
                st.changed.extend(d.changed_parts);
                st.dirty = true;
            }
            urgent = st.terminal.is_some() || !st.confirms.is_empty() || !st.resolved.is_empty();
            if st.scheduled {
                return;
            }
            st.scheduled = true;
        }
        let delay = if urgent {
            Duration::ZERO
        } else {
            let since = self.st.lock().unwrap().last_flush.map(|t| t.elapsed()).unwrap_or(FLUSH_INTERVAL);
            FLUSH_INTERVAL.saturating_sub(since)
        };
        let pipe = self.clone();
        let deliver = move || {
            let panel = pipe.panel;
            with_panel(panel, move |m| m.flush_turn(&pipe));
        };
        if delay.is_zero() { run_on_main(deliver) } else { run_on_main_after(delay, deliver) }
    }

    /// [`ChatHooks::agent_moves`] signals `ev` raises. `ToolStarted` is emitted right before the tool
    /// runs, so `Began` reaches main ahead of the vault's tree event; a confirm releases the guard
    /// until the user approves (the op runs right after `ConfirmResolved`).
    fn track_moves(&self, ev: &AgentEvent) -> Vec<AgentMove> {
        let mut st = self.st.lock().unwrap();
        match ev {
            AgentEvent::ToolStarted { call_id, tool, .. } if MOVE_TOOLS.contains(&tool.as_str()) => {
                st.moves_open.insert(call_id.clone());
                vec![AgentMove::Began]
            }
            AgentEvent::ConfirmRequired { id, op } if st.moves_open.remove(op.call.id()) => {
                st.moves_confirming.insert(id.clone(), op.call.id().to_owned());
                vec![AgentMove::Finished(Vec::new())]
            }
            AgentEvent::ConfirmResolved { id, approved } => match st.moves_confirming.remove(id) {
                Some(call) if *approved => {
                    st.moves_open.insert(call);
                    vec![AgentMove::Began]
                }
                _ => Vec::new(),
            },
            AgentEvent::ToolFinished { call_id, change, result, .. } => {
                let pairs = change.as_ref().map(|c| move_pairs(c, result.as_ref())).unwrap_or_default();
                if st.moves_open.remove(call_id) {
                    vec![AgentMove::Finished(pairs)]
                } else if pairs.is_empty() {
                    Vec::new()
                } else {
                    vec![AgentMove::Began, AgentMove::Finished(pairs)]
                }
            }
            AgentEvent::Thinking | AgentEvent::Done { .. } | AgentEvent::Error(_) => {
                st.moves_confirming.clear();
                st.moves_open.drain().map(|_| AgentMove::Finished(Vec::new())).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Takes the pending batch (main thread).
    pub(crate) fn take(&self) -> PipeBatch {
        let mut st = self.st.lock().unwrap();
        st.scheduled = false;
        st.last_flush = Some(Instant::now());
        let message = if st.dirty {
            st.dirty = false;
            let changed: Vec<usize> = std::mem::take(&mut st.changed).into_iter().collect();
            let msg = st.folder.message().clone();
            let delta = MessageDelta { id: msg.id, generation: st.folder.generation(), changed_parts: changed };
            Some((msg, delta))
        } else {
            None
        };
        PipeBatch {
            message,
            confirms: std::mem::take(&mut st.confirms),
            resolved: std::mem::take(&mut st.resolved),
            paths: std::mem::take(&mut st.paths),
            terminal: st.terminal.take(),
        }
    }
}

/// Tools that move/rename notes and folders.
const MOVE_TOOLS: [&str; 2] = ["move", "rename"];

/// Old→new pairs of an applied move/rename `change` (notes and folders). `result` = the tool's
/// structured data, which lists every item of a multi-item move (`moved: [{from, path}]`); without it
/// (undo of a stored change) the other items are recovered from `also` (moved items land in the
/// change's folder under their own names).
pub fn move_pairs(change: &ChangeRecord, result: Option<&serde_json::Value>) -> Vec<(RelPath, RelPath)> {
    if !matches!(change.op, ChangeOp::Move | ChangeOp::Rename) {
        return Vec::new();
    }
    let Some(from) = change.from.clone() else { return Vec::new() };
    if let Some(list) = result.and_then(|r| r.get("moved")).and_then(serde_json::Value::as_array) {
        let pairs: Vec<(RelPath, RelPath)> = list
            .iter()
            .filter_map(|m| Some((RelPath::new(m.get("from")?.as_str()?).ok()?, RelPath::new(m.get("path")?.as_str()?).ok()?)))
            .filter(|(f, t)| f != t)
            .collect();
        if !pairs.is_empty() {
            return pairs;
        }
    }
    let mut pairs = vec![(from, change.path.clone())];
    if change.op == ChangeOp::Move {
        let dest = change.path.parent().unwrap_or_default();
        for a in &change.also {
            if a.parent().as_ref() != Some(&dest)
                && let Ok(to) = dest.join(a.name())
                && change.also.contains(&to)
            {
                pairs.push((a.clone(), to));
            }
        }
    }
    pairs
}

/// What undoing `changes` (in applied order) moves: per move/rename change, newest first, its
/// reversed pairs.
fn undo_moves<'a>(changes: impl IntoIterator<Item = &'a ChangeRecord>) -> Vec<Vec<(RelPath, RelPath)>> {
    let mut out: Vec<Vec<(RelPath, RelPath)>> = changes
        .into_iter()
        .map(|c| move_pairs(c, None).into_iter().map(|(from, to)| (to, from)).collect::<Vec<_>>())
        .filter(|p| !p.is_empty())
        .collect();
    out.reverse();
    out
}

// ---------------------------------------------------------------- scope ↔ context

/// Stored chat context of a scope (1.x `ChatContext`, absolute paths).
pub fn scope_to_context(vault: &Vault, scope: &Scope) -> ChatContext {
    match scope {
        Scope::Vault => ChatContext::Vault,
        Scope::Folder(p) => {
            let abs = vault.root().join(p.as_str());
            let snap = vault.snapshot();
            let count = snap.find(p).map(|id| snap.node(id).recursive_notes as usize).unwrap_or(0);
            ChatContext::Folder { name: p.name().to_owned(), file_count: count, path: abs.to_string_lossy().into_owned() }
        }
        Scope::Note(p) => ChatContext::File { name: p.name().to_owned(), path: vault.root().join(p.as_str()).to_string_lossy().into_owned() },
    }
}

/// Scope of a stored chat context; paths outside this vault (or gone) → whole vault.
pub fn context_to_scope(vault: &Vault, ctx: &ChatContext) -> Scope {
    let rel = |path: &str| vault.rel(std::path::Path::new(path));
    match ctx {
        ChatContext::Folder { path, .. } => match rel(path) {
            Some(p) if !p.is_root() => Scope::Folder(p),
            _ => Scope::Vault,
        },
        ChatContext::File { path, .. } => rel(path).map(Scope::Note).unwrap_or(Scope::Vault),
        ChatContext::Vault | ChatContext::Selection { .. } => Scope::Vault,
    }
}

/// Default scope for what the user is looking at (specs/06 §6.1): the open note's folder, else the
/// selected folder; the vault root = whole vault.
pub fn scope_for_location(cwd: &RelPath, note: Option<&RelPath>) -> Scope {
    let folder = match note {
        Some(n) => n.parent().unwrap_or_else(RelPath::root),
        None => cwd.clone(),
    };
    if folder.is_root() { Scope::Vault } else { Scope::Folder(folder) }
}

fn same_context(a: &ChatContext, b: &ChatContext) -> bool {
    match (a, b) {
        (ChatContext::Vault, ChatContext::Vault) => true,
        (ChatContext::File { path: x, .. }, ChatContext::File { path: y, .. }) => x == y,
        (ChatContext::Folder { path: x, .. }, ChatContext::Folder { path: y, .. }) => x == y,
        (ChatContext::Selection { file_name: x }, ChatContext::Selection { file_name: y }) => x == y,
        _ => false,
    }
}

// ---------------------------------------------------------------- the model

impl ChatPanelModel {
    /// Builds the panel and its subscriptions (store, engines, speech). Main thread.
    pub fn new_handle(svc: ChatServices) -> ChatPanelHandle {
        let id = NEXT_PANEL.fetch_add(1, Ordering::Relaxed);
        let (cwd, note) = (svc.hooks.location)();
        let engine = svc.engines.snapshot();
        let mic_available = svc.speech.as_ref().is_some_and(SpeechService::available);
        let model = ChatPanelModel {
            session: SessionId::new(),
            scope: scope_for_location(&cwd, note.as_ref()),
            composer: ComposerState::new(engine.think_longer),
            engine,
            context_usage: ContextUsage::default(),
            messages: Rc::new(RefCell::new(MessageList::default())),
            running: None,
            id,
            svc: svc.clone(),
            persisted: false,
            title: String::new(),
            scope_auto: true,
            editing: None,
            dock: None,
            popover: None,
            popover_anchor: None,
            reduce_motion: None,
            rail: RailState::new(Settings.chat_rail_open()),
            visible: true,
            drop_hover: false,
            mic_available,
            voice: None,
            ctl: ComposerController::new(),
            composer_focus: State::new(false),
            model_menu_open: State::new(false),
            scope_query: State::new(String::new()),
            rename_text: State::new(String::new()),
            renaming: None,
            rail_hover: None,
            dock_pulse: 0,
            composer_height: 0.0,
            engine_ui: crate::ui::chat::header::make_engine_ui(&svc),
            turns: HashMap::new(),
            searcher: MentionSearcher::default(),
            load_generation: 0,
            _subs: Vec::new(),
        };
        let h = Rc::new(RefCell::new(model));
        PANELS.with(|p| p.borrow_mut().insert(id, Rc::downgrade(&h)));

        let mut subs: Vec<Box<dyn std::any::Any>> = Vec::new();
        subs.push(Box::new(svc.agent.sessions().subscribe(Arc::new(move |ev: &StoreEvent| {
            let ev = ev.clone();
            hop(id, move |m| m.on_store_event(ev));
        }))));
        subs.push(Box::new(svc.engines.subscribe(Arc::new(move |snap: &EngineSnapshot| {
            let snap = snap.clone();
            hop(id, move |m| m.on_engine(snap));
        }))));
        {
            let w = Rc::downgrade(&h);
            subs.push(Box::new(KeyMonitor::local_key_down(move |ev: &KeyEvent| {
                let Some(rc) = w.upgrade() else { return false };
                let Ok(mut m) = rc.try_borrow_mut() else { return false };
                super::shortcut(&mut m, ev)
            })));
        }
        if let Some(speech) = &svc.speech {
            subs.push(Box::new(speech.observe(Arc::new(move || hop(id, |m| m.on_speech_changed())))));
            // Deferred like every other model update: actions fired while the model is borrowed
            // (Esc → `escape` → `cancel` restores the draft) must not be dropped.
            let voice = VoiceController::new(speech.clone(), Rc::new(move |a: sage_speech::VoiceAction| hop(id, move |m| m.on_voice_action(a))));
            h.borrow_mut().voice = Some(Rc::new(voice));
        }
        {
            let mut guard = h.borrow_mut();
            let m = &mut *guard;
            m._subs = subs;
            m.rail.refresh(&m.svc.agent, m.svc.vault.root());
            m.refresh_usage();
            m.list_unknown_model();
        }
        h
    }

    pub fn services(&self) -> &ChatServices {
        &self.svc
    }

    pub fn controller(&self) -> &ComposerController {
        &self.ctl
    }

    /// The live turn of the visible chat.
    pub fn is_running(&self) -> bool {
        self.turns.get(&self.session).is_some_and(|t| t.live)
    }

    /// Chats with a streaming answer (rail «run» dot).
    pub fn running_sessions(&self) -> impl Iterator<Item = SessionId> + '_ {
        self.turns.iter().filter(|(_, t)| t.live).map(|(id, _)| *id)
    }

    fn toast(&self, text: impl Into<String>, error: bool) {
        (self.svc.hooks.show_toast)(text.into(), error);
    }

    // ---- workspace ----

    /// `WorkspaceState` for the next request: vault + index, current folder/note, scope (R4).
    pub fn workspace(&self) -> WorkspaceState {
        let (loc_cwd, note) = (self.svc.hooks.location)();
        let cwd = match &self.scope {
            // Whole-vault search and the user's current folder are independent.
            // Clearing the filter must not lose the folder used for «here» or
            // a relative subfolder when the note is still open.
            Scope::Vault => loc_cwd,
            Scope::Folder(p) => p.clone(),
            Scope::Note(p) => p.parent().unwrap_or_else(RelPath::root),
        };
        let current_note = match &self.scope {
            Scope::Note(p) => Some(p.clone()),
            _ => note,
        };
        WorkspaceState {
            vault: self.svc.vault.clone(),
            index: self.svc.index.clone(),
            cwd,
            current_note,
            selection: None,
            scope: self.scope.clone(),
            language: localization::language(),
            sidebar_sort: match Settings.sidebar_sort() {
                SidebarSort::Name => SortOrder::Name,
                SidebarSort::Modified => SortOrder::Modified,
            },
            now: None,
            writes_enabled: true,
            git_commit: (self.svc.hooks.git_commit)(),
        }
    }

    /// Context meter (worker): used tokens of this chat with the selected engine.
    pub fn refresh_usage(&self) {
        let (agent, session, ws, id, persisted) = (self.svc.agent.clone(), self.session, self.workspace(), self.id, self.persisted);
        let spawned = std::thread::Builder::new().name("sage-chat-usage".into()).spawn(move || {
            let u = if persisted { agent.context_usage(session, &ws) } else { ContextUsage::default() };
            hop(id, move |m| {
                if m.session == session && m.context_usage != u {
                    m.context_usage = u;
                    invalidate();
                }
            });
        });
        if let Err(e) = spawned {
            kit_platform::log::Logger::new("chat").error(&format!("usage thread: {e}"));
        }
    }

    // ---- inbound ----

    fn on_store_event(&mut self, ev: StoreEvent) {
        if let StoreEvent::Removed(id) = &ev {
            self.turns.remove(id);
            if *id == self.session {
                self.start_draft();
            }
        }
        if let StoreEvent::Changed(id) = &ev {
            if *id == self.session {
                if let Some(meta) = self.svc.agent.sessions().meta(*id) {
                    self.title = meta.title;
                }
            }
        }
        self.rail.refresh(&self.svc.agent, self.svc.vault.root());
        invalidate();
    }

    fn on_engine(&mut self, snap: EngineSnapshot) {
        if self.engine != snap {
            self.composer.think_longer = snap.think_longer;
            self.engine = snap;
            self.refresh_usage();
            self.list_unknown_model();
            invalidate();
        }
    }

    /// The model chip names the model that will answer. With a key but no stored model (auto pick)
    /// and no listing yet this session it could only say «DeepSeek» next to the «DeepSeek» segment:
    /// list the provider's models once in the background (a failed listing is not retried here).
    fn list_unknown_model(&self) {
        let Some(p) = self.engine.selected.cloud() else { return };
        let c = self.engine.cloud(p);
        if c.has_key && c.model.is_none() && c.models.is_empty() && !c.checking && c.list_error.is_none() {
            self.svc.engines.refresh_models(p);
        }
    }

    fn on_speech_changed(&mut self) {
        let a = self.svc.speech.as_ref().is_some_and(SpeechService::available);
        if a != self.mic_available {
            self.mic_available = a;
            invalidate();
        }
    }

    fn on_voice_action(&mut self, a: sage_speech::VoiceAction) {
        match a {
            sage_speech::VoiceAction::SetInput(s) => self.composer.value.set(ComposerValue::plain(s)),
            sage_speech::VoiceAction::Send(s) => {
                self.composer.value.set(ComposerValue::plain(s));
                self.send();
            }
            sage_speech::VoiceAction::Toast { text, error, .. } => self.toast(t(text), error),
        }
        invalidate();
    }

    /// Location changed (shell: note opened / folder selected). The scope follows it unless the user
    /// chose one for this chat.
    pub fn location_changed(&mut self) {
        if !self.scope_auto {
            return;
        }
        let (cwd, note) = (self.svc.hooks.location)();
        let s = scope_for_location(&cwd, note.as_ref());
        if s != self.scope {
            self.scope = s;
            invalidate();
        }
    }

    /// Shell: the chat became visible / hidden (kept alive at opacity 0, 1.1.0).
    pub fn set_visible(&mut self, v: bool) {
        self.visible = v;
        if v {
            self.location_changed();
        }
    }

    // ---- sending ----

    /// ↩ / ⬆: sends the composer (or runs a slash command, or resends an edited message).
    pub fn send(&mut self) {
        let value = self.composer.value.get();
        let text = value.text.trim().to_owned();
        if text.is_empty() && self.composer.attachments.is_empty() {
            return;
        }
        if self.is_running() && self.editing.is_none() {
            return;
        }
        if let Some(cmd) = slash::parse(&text) {
            self.composer.clear();
            self.popover = None;
            self.run_slash(cmd);
            return;
        }
        if let Some(msg) = self.editing.take() {
            self.composer.clear();
            self.edit_and_resend(msg, text);
            return;
        }
        let attachments = attachments_from(&value, &self.composer.attachments);
        self.composer.clear();
        self.popover = None;
        self.send_input(UserInput { text, attachments });
    }

    /// Sends `input` as a new user message of the visible chat.
    pub fn send_input(&mut self, input: UserInput) {
        self.ensure_persisted();
        let session = self.session;
        let pipe = self.pipe(session);
        let ws = self.workspace();
        (self.svc.hooks.before_send)();
        let handle = self.svc.agent.send(session, input.clone(), ws, pipe.sink());
        let mut user = Message::user(input.text.trim(), input.attachments);
        if let Some(uid) = handle.user_id() {
            user.id = uid;
        }
        self.messages.borrow_mut().upsert(user, None);
        self.begin_answer(session, handle, pipe);
    }

    /// The event pipe of a new turn of `session`.
    fn pipe(&self, session: SessionId) -> Arc<TurnPipe> {
        TurnPipe::new(self.id, session, self.svc.hooks.agent_moves.clone())
    }

    /// Undo of agent moves ([`undo_moves`]): `Began` per move now, on main before the worker touches
    /// the vault; the worker calls the returned closure with the undo's outcome.
    fn begin_undo_moves(&self, moves: Vec<Vec<(RelPath, RelPath)>>) -> impl FnOnce(bool) + Send + 'static {
        let hook = self.svc.hooks.agent_moves.clone();
        for _ in &moves {
            hook(AgentMove::Began);
        }
        move |ok| {
            for m in moves {
                hook(AgentMove::Finished(if ok { m } else { Vec::new() }));
            }
        }
    }

    /// Shows the empty answer + «Думаю…» row in the same frame (specs/06 §0) and tracks the turn.
    fn begin_answer(&mut self, session: SessionId, handle: TurnHandle, pipe: Arc<TurnPipe>) {
        let answer = handle.answer_id();
        let mut msg = Message::assistant();
        msg.id = answer;
        {
            let mut list = self.messages.borrow_mut();
            list.upsert(msg, None);
            list.set_running(Some(answer));
            list.scroll_to_bottom(true);
        }
        self.running = Some(handle.clone());
        self.turns.insert(session, TurnSlot { handle, pipe, answer, live: true });
        invalidate();
    }

    /// Main-thread delivery of a coalesced pipe batch.
    pub(crate) fn flush_turn(&mut self, pipe: &Arc<TurnPipe>) {
        let session = pipe.session;
        let Some(slot) = self.turns.get(&session) else { return };
        if !Arc::ptr_eq(&slot.pipe, pipe) {
            return;
        }
        let answer = slot.answer;
        let batch = pipe.take();
        let visible = session == self.session;
        if let Some((mut msg, mut delta)) = batch.message {
            msg.id = answer;
            delta.id = answer;
            if visible {
                let mut list = self.messages.borrow_mut();
                // The pipe folds events only; «локально вместо …» is known to the panel (answer_locally).
                if msg.instead_of.is_none() {
                    msg.instead_of = list.get(answer).and_then(|m| m.instead_of.clone());
                }
                list.upsert(msg, Some(&delta));
            }
        }
        for (id, op) in batch.confirms {
            self.dock = Some(Dock::Confirm { session, id, op });
        }
        if !batch.paths.is_empty() {
            (self.svc.hooks.notes_changed)(&batch.paths);
        }
        for id in batch.resolved {
            if matches!(&self.dock, Some(Dock::Confirm { id: x, .. }) if *x == id) {
                self.dock = None;
            }
        }
        if let Some(err) = batch.terminal {
            if let Some(s) = self.turns.get_mut(&session) {
                s.live = false;
            }
            if matches!(&self.dock, Some(Dock::Confirm { session: s, .. }) if *s == session) {
                self.dock = None;
            }
            if visible {
                self.messages.borrow_mut().set_running(None);
                self.running = None;
                self.refresh_usage();
            }
            if let Some(e) = err {
                kit_platform::log::Logger::new("chat").info(&format!("turn ended with {e}"));
            }
        }
        invalidate();
    }

    /// ■ / Esc: stops the visible chat's answer (partial answer kept, never falls back).
    pub fn stop(&mut self) {
        if let Some(slot) = self.turns.get(&self.session).filter(|s| s.live) {
            slot.handle.cancel();
        }
    }

    /// Creates the stored session for a new chat on its first message (scope = its context).
    fn ensure_persisted(&mut self) {
        if self.persisted {
            return;
        }
        let ctx = scope_to_context(&self.svc.vault, &self.scope);
        let id = self.svc.agent.sessions().create(self.svc.vault.root(), ctx);
        self.session = id;
        self.persisted = true;
        self.rail.active = Some(id);
    }

    // ---- regenerate / edit & resend ----

    fn last_user_message(&self) -> Option<MessageId> {
        let s = self.svc.agent.sessions().load_arc(self.session).ok()?;
        s.messages.iter().rev().find(|m| m.role == Role::User).map(|m| m.id)
    }

    /// Turns after `msg` whose changes are still applied + how many notes they changed.
    fn changes_after(&self, msg: MessageId) -> (Vec<TurnId>, usize) {
        let turns = self.svc.agent.changes_after(self.session, msg);
        if turns.is_empty() {
            return (turns, 0);
        }
        let notes = self
            .svc
            .agent
            .sessions()
            .load_arc(self.session)
            .ok()
            .map(|s| {
                let mut paths = BTreeSet::new();
                for m in s.messages.iter().skip_while(|m| m.id != msg) {
                    for c in m.applied_changes() {
                        paths.insert(c.path.clone());
                    }
                }
                paths.len()
            })
            .unwrap_or(0);
        (turns, notes)
    }

    /// ↻ (▾ = another engine). Asks about the previous answer's changes first (specs/06 §7).
    pub fn regenerate(&mut self, engine: Option<AiEngine>) {
        if self.is_running() || !self.persisted {
            return;
        }
        let Some(user) = self.last_user_message() else { return };
        let (turns, notes) = self.changes_after(user);
        if !turns.is_empty() {
            self.dock = Some(Dock::UndoPrevious { turns, notes, then: AfterUndo::Regenerate(engine) });
            invalidate();
            return;
        }
        self.do_regenerate(engine);
    }

    fn do_regenerate(&mut self, engine: Option<AiEngine>) {
        let Some(user) = self.last_user_message() else { return };
        let session = self.session;
        let pipe = self.pipe(session);
        (self.svc.hooks.before_send)();
        let handle = self.svc.agent.regenerate(session, engine, self.workspace(), pipe.sink());
        self.messages.borrow_mut().truncate_after(user);
        self.begin_answer(session, handle, pipe);
    }

    /// ✎ on a user message: puts its text into the composer; the next send replaces it and drops
    /// later turns (no branches in 2.0).
    pub fn begin_edit(&mut self, msg: MessageId) {
        let Some(text) = self.messages.borrow().get(msg).filter(|m| m.role == Role::User).map(|m| m.text.clone()) else { return };
        self.editing = Some(msg);
        self.composer.value.set(ComposerValue::plain(text));
        self.composer_focus.set(true);
        invalidate();
    }

    /// ↑ in an empty composer = edit the last user message.
    pub fn edit_last(&mut self) -> bool {
        let last = self.messages.borrow().last_user().map(|m| m.id);
        match last {
            Some(id) if !self.is_running() => {
                self.begin_edit(id);
                true
            }
            _ => false,
        }
    }

    pub fn cancel_edit(&mut self) {
        if self.editing.take().is_some() {
            self.composer.clear();
            invalidate();
        }
    }

    pub fn edit_and_resend(&mut self, msg: MessageId, text: String) {
        if text.trim().is_empty() {
            return;
        }
        let (turns, notes) = self.changes_after(msg);
        if !turns.is_empty() {
            self.dock = Some(Dock::UndoPrevious { turns, notes, then: AfterUndo::Resend { msg, text } });
            invalidate();
            return;
        }
        self.do_resend(msg, text);
    }

    fn do_resend(&mut self, msg: MessageId, text: String) {
        let session = self.session;
        let pipe = self.pipe(session);
        let attachments = self.messages.borrow().get(msg).map(|m| m.attachments.clone()).unwrap_or_default();
        (self.svc.hooks.before_send)();
        let handle = self.svc.agent.edit_and_resend(session, msg, text.clone(), self.workspace(), pipe.sink());
        let mut user = Message::user(text.trim(), attachments);
        if let Some(uid) = handle.user_id() {
            user.id = uid;
        }
        {
            let mut list = self.messages.borrow_mut();
            list.truncate_from(msg);
            list.upsert(user, None);
        }
        self.begin_answer(session, handle, pipe);
    }

    /// Dock «Отменить изменения» / «Оставить».
    pub fn resolve_undo_previous(&mut self, undo: bool) {
        let Some(Dock::UndoPrevious { turns, then, .. }) = self.dock.take() else { return };
        if !undo {
            self.after_undo(then);
            return;
        }
        let (agent, vault, id) = (self.svc.agent.clone(), self.svc.vault.clone(), self.id);
        let moves = {
            let list = self.messages.borrow();
            let changes: Vec<ChangeRecord> = list
                .messages()
                .filter(|m| m.turn.as_ref().is_some_and(|t| turns.contains(t)))
                .flat_map(|m| m.applied_changes().cloned().collect::<Vec<_>>())
                .collect();
            undo_moves(&changes)
        };
        let moved = self.begin_undo_moves(moves);
        std::thread::spawn(move || {
            let r = agent.undo_turns(&vault, &turns);
            moved(r.is_ok());
            hop(id, move |m| {
                match r {
                    Ok(paths) => (m.svc.hooks.notes_changed)(&paths),
                    Err(e) => m.toast(e.to_string(), true),
                }
                // No transcript reload: the undone answers are exactly the ones the regenerate /
                // resend below replaces (an async reload would race it and bring them back).
                m.after_undo(then);
            });
        });
        invalidate();
    }

    fn after_undo(&mut self, then: AfterUndo) {
        match then {
            AfterUndo::Regenerate(e) => self.do_regenerate(e),
            AfterUndo::Resend { msg, text } => self.do_resend(msg, text),
        }
    }

    // ---- confirm dock ----

    /// Approve / cancel a pending destructive op (dock buttons, Esc = cancel).
    pub fn confirm(&mut self, id: &str, approve: bool) {
        let Some(Dock::Confirm { session, id: did, .. }) = &self.dock else { return };
        if did != id {
            return;
        }
        if let Some(slot) = self.turns.get(session) {
            slot.handle.confirm(id, approve);
        }
        self.dock = None;
        invalidate();
    }

    /// Esc order (1.1.0 + specs/06 §7): cancel dictation (draft restored) → close popover → cancel
    /// the dock → stop → cancel edit → unfocus.
    pub fn escape(&mut self) -> bool {
        if let Some(v) = self.voice.clone().filter(|v| v.shows_overlay()) {
            v.cancel();
            invalidate();
            return true;
        }
        if self.model_menu_open.get() {
            self.model_menu_open.set(false);
            return true;
        }
        if self.popover.take().is_some() {
            self.searcher.cancel();
            invalidate();
            return true;
        }
        match self.dock.clone() {
            Some(Dock::Confirm { id, .. }) => {
                self.confirm(&id, false);
                return true;
            }
            Some(_) => {
                self.dock = None;
                invalidate();
                return true;
            }
            None => {}
        }
        if self.renaming.take().is_some() {
            invalidate();
            return true;
        }
        if self.rail.overlay && self.rail.open && !self.is_running() {
            self.dismiss_rail_overlay();
            return true;
        }
        if self.is_running() {
            self.stop();
            return true;
        }
        if self.editing.is_some() {
            self.cancel_edit();
            return true;
        }
        if self.composer_focus.get() {
            self.composer_focus.set(false);
            return true;
        }
        false
    }

    // ---- change cards / answer actions (transcript callbacks) ----

    fn reload_message(&mut self, session: SessionId, msg: MessageId) {
        if session != self.session {
            return;
        }
        if let Some(m) = self.svc.agent.sessions().load_arc(session).ok().and_then(|s| s.messages.iter().find(|m| m.id == msg).cloned()) {
            self.messages.borrow_mut().upsert(m, None);
        }
        invalidate();
    }

    pub fn undo_change(&mut self, msg: MessageId, c: ChangeId) {
        let (agent, vault, id, session) = (self.svc.agent.clone(), self.svc.vault.clone(), self.id, self.session);
        let change: Option<ChangeRecord> = self.messages.borrow().get(msg).and_then(|m| {
            m.parts.iter().find_map(|p| match p {
                sage_ai::Part::Change { change, .. } if change.id == c => Some(change.clone()),
                _ => None,
            })
        });
        let paths: Vec<RelPath> = change
            .as_ref()
            .map(|ch| std::iter::once(ch.path.clone()).chain(ch.from.clone()).chain(ch.also.iter().cloned()).collect())
            .unwrap_or_default();
        let moved = self.begin_undo_moves(undo_moves(change.as_ref()));
        std::thread::spawn(move || {
            let r = agent.undo_change(&vault, session, msg, &c);
            moved(r.is_ok());
            hop(id, move |m| {
                match r {
                    Ok(()) => (m.svc.hooks.notes_changed)(&paths),
                    Err(e) => m.toast(e, true),
                }
                m.reload_message(session, msg);
            });
        });
    }

    pub fn accept_change(&mut self, msg: MessageId, c: ChangeId) {
        self.svc.agent.accept_change(self.session, msg, &c);
        self.reload_message(self.session, msg);
    }

    /// «Отменить изменения ответа» (Cursor-style checkpoint: files revert, messages stay).
    pub fn undo_turn(&mut self, msg: MessageId) {
        let (agent, vault, id, session) = (self.svc.agent.clone(), self.svc.vault.clone(), self.id, self.session);
        let changes: Vec<ChangeRecord> =
            self.messages.borrow().get(msg).map(|m| m.applied_changes().cloned().collect()).unwrap_or_default();
        let moved = self.begin_undo_moves(undo_moves(&changes));
        std::thread::spawn(move || {
            let r = agent.undo_answer(&vault, session, msg);
            moved(r.is_ok());
            hop(id, move |m| {
                match r {
                    Ok(paths) => (m.svc.hooks.notes_changed)(&paths),
                    Err(e) => m.toast(e, true),
                }
                m.reload_message(session, msg);
            });
        });
    }

    /// «➕ В заметку ▾»: at the editor caret, appended to the open note, or as a new note in the scope
    /// folder — the last two through the tool layer (undo journal).
    pub fn insert_into_note(&mut self, msg: MessageId, how: InsertMode) {
        let Some(text) = self.messages.borrow().get(msg).map(|m| m.text.clone()) else { return };
        let (_, note) = (self.svc.hooks.location)();
        let how = match how {
            InsertMode::AtCursor => {
                if !(self.svc.hooks.insert_at_cursor)(text) {
                    self.toast(t(Key::ChatSlashNoNote), true);
                }
                return;
            }
            InsertMode::Append => match note {
                Some(n) => NoteInsert::Append(n),
                None => {
                    self.toast(t(Key::ChatSlashNoNote), true);
                    return;
                }
            },
            InsertMode::NewNote => NoteInsert::NewNote { folder: self.scope_folder() },
        };
        let (agent, ws, id, session) = (self.svc.agent.clone(), self.workspace(), self.id, self.session);
        std::thread::spawn(move || {
            let r = agent.insert_into_note(session, msg, how, &ws);
            hop(id, move |m| {
                match r {
                    Ok(change) => {
                        (m.svc.hooks.notes_changed)(std::slice::from_ref(&change.path));
                        m.toast(t(Key::ChatSlashNoteCreated), false);
                    }
                    Err(e) => m.toast(e, true),
                }
                m.reload_message(session, msg);
            });
        });
    }

    fn scope_folder(&self) -> RelPath {
        match &self.scope {
            Scope::Vault => RelPath::root(),
            Scope::Folder(p) => p.clone(),
            Scope::Note(p) => p.parent().unwrap_or_else(RelPath::root),
        }
    }

    /// Error card actions (specs/06 §7 «Retry after error»).
    pub fn error_action(&mut self, msg: MessageId, a: ErrorAction) {
        match a {
            ErrorAction::Retry => self.regenerate(None),
            ErrorAction::AnswerLocally => self.answer_locally(msg),
            ErrorAction::ConnectKey(_) | ErrorAction::OpenSettings | ErrorAction::DownloadModel => (self.svc.hooks.open_settings)("ai"),
        }
    }

    /// «Ответить локально» after a cloud error (decision 6; never automatic).
    pub fn answer_locally(&mut self, msg: MessageId) {
        let session = self.session;
        let Some(slot) = self.turns.get(&session) else { return };
        if slot.live || slot.answer != msg {
            return;
        }
        let handle = slot.handle.clone();
        let pipe = slot.pipe.clone();
        // The engine that failed (stored answer; the UI fold has no engine on an error) — read
        // before the rerun replaces that answer.
        let failed_engine = self.svc.agent.sessions().load_arc(session).ok().and_then(|s| s.messages.iter().find(|m| m.id == msg).and_then(|m| m.engine.clone()));
        (self.svc.hooks.before_send)();
        handle.answer_locally();
        let answer = handle.answer_id();
        if answer == msg {
            return; // not a cloud error: nothing re-ran
        }
        let keep = self.messages.borrow().get(msg).is_some_and(|m| m.applied_changes().next().is_some());
        if !keep {
            self.messages.borrow_mut().truncate_from(msg);
        }
        let mut placeholder = Message::assistant();
        placeholder.id = answer;
        placeholder.instead_of = failed_engine;
        {
            let mut list = self.messages.borrow_mut();
            list.upsert(placeholder, None);
            list.set_running(Some(answer));
            list.scroll_to_bottom(true);
        }
        self.running = Some(handle.clone());
        self.turns.insert(session, TurnSlot { handle, pipe, answer, live: true });
        invalidate();
    }

    // ---- scope ----

    pub fn set_scope(&mut self, s: Scope) {
        self.scope_auto = false;
        if self.scope == s {
            return;
        }
        self.scope = s;
        if self.persisted {
            self.svc.agent.sessions().set_context(self.session, scope_to_context(&self.svc.vault, &self.scope));
        }
        self.popover = None;
        self.refresh_usage();
        invalidate();
    }

    /// × on the scope chip: the whole vault in one click.
    pub fn clear_scope(&mut self) {
        self.set_scope(Scope::Vault);
    }

    pub fn open_scope_picker(&mut self) {
        self.scope_query.set(String::new());
        self.popover = Some(Popover::Scope { folders: self.scope_candidates(""), selected: 0 });
        invalidate();
    }

    /// Folders for the scope picker: query matches on name/path, else the most recently changed.
    pub fn scope_candidates(&self, query: &str) -> Vec<RelPath> {
        let q = query.trim().to_lowercase();
        let snap = self.svc.vault.snapshot();
        let mut v: Vec<(std::time::SystemTime, RelPath)> = snap
            .nodes()
            .map(|(_, n)| n)
            .filter(|n| n.is_folder() && !n.path.is_root() && !n.path.is_hidden())
            .filter(|n| q.is_empty() || n.path.as_str().to_lowercase().contains(&q))
            .map(|n| (n.newest_descendant, n.path.clone()))
            .collect();
        v.sort_by(|a, b| b.0.cmp(&a.0));
        v.into_iter().take(8).map(|x| x.1).collect()
    }

    pub fn scope_query_changed(&mut self) {
        let q = self.scope_query.get();
        if let Some(Popover::Scope { .. }) = self.popover {
            self.popover = Some(Popover::Scope { folders: self.scope_candidates(&q), selected: 0 });
            invalidate();
        }
    }

    // ---- attachments ----

    /// Adds a mention/quote to the context strip (drag and drop, «спросить про выделенное»).
    pub fn attach(&mut self, a: Attachment) {
        if let Attachment::Mention { mention } = &a {
            if self.composer.attachments.iter().any(|x| matches!(x, Attachment::Mention { mention: m } if m == mention)) {
                return;
            }
            if self.composer.mention_count() >= MAX_MENTIONS {
                self.toast(t(Key::ChatComposerMentionLimit), true);
                return;
            }
        }
        if matches!(a, Attachment::Quote { .. }) {
            // One quote at a time; it goes out once with the next message.
            self.composer.attachments.retain(|x| !matches!(x, Attachment::Quote { .. }));
        }
        self.composer.attachments.push(a);
        invalidate();
    }

    pub fn remove_attachment(&mut self, i: usize) {
        if i < self.composer.attachments.len() {
            self.composer.attachments.remove(i);
            invalidate();
        }
    }

    /// ⌘L / «В чат» from the editor: quote attachment + focus.
    pub fn ask_about_selection(&mut self, note: RelPath, lines: (u32, u32), text: String) {
        self.attach(Attachment::Quote { note, lines, text });
        self.composer_focus.set(true);
    }

    /// Dropped sidebar rows / Finder files → mention pills. Paths outside this vault → toast.
    pub fn drop_paths(&mut self, items: Vec<(RelPath, bool)>, outside: bool) {
        for (p, folder) in items {
            let m = if folder { Mention::Folder(p) } else { Mention::Note(p) };
            self.attach(Attachment::Mention { mention: m });
        }
        if outside {
            self.toast(t(Key::ChatDropOutside), true);
        }
        self.drop_hover = false;
        invalidate();
    }

    // ---- composer popovers ----

    /// After every composer value change: open/refresh/close the @- or /-popover.
    pub fn composer_changed(&mut self) {
        if matches!(self.popover, Some(Popover::Scope { .. }) | Some(Popover::HeaderMenu)) {
            return;
        }
        let value = self.composer.value.get();
        if value.is_empty() && self.editing.is_some() {
            self.editing = None;
        }
        // `/` only at the very start of the message.
        if value.tokens.is_empty() {
            if let Some(q) = value.text.strip_prefix('/').filter(|q| !q.contains(char::is_whitespace)) {
                let items = slash::filter(q);
                if items.is_empty() {
                    self.popover = None;
                } else {
                    let selected = match &self.popover {
                        Some(Popover::Slash { selected, .. }) => (*selected).min(items.len() - 1),
                        _ => 0,
                    };
                    self.popover = Some(Popover::Slash { query: q.to_owned(), items, selected });
                }
                invalidate();
                return;
            }
        }
        match self.ctl.query_before_caret('@') {
            Some(q) if q.chars().count() <= 40 => self.request_mentions(q),
            _ => {
                if matches!(self.popover, Some(Popover::Mention { .. }) | Some(Popover::Slash { .. })) {
                    self.popover = None;
                    self.searcher.cancel();
                    invalidate();
                }
            }
        }
    }

    /// Starts (or refreshes) the @-popover for `query`; results arrive from a worker.
    pub fn request_mentions(&mut self, query: String) {
        match &mut self.popover {
            Some(Popover::Mention { query: q, .. }) => *q = query.clone(),
            _ => {
                self.popover = Some(Popover::Mention { query: query.clone(), results: MentionResults::default(), selected: 0 });
                // The `@` itself (also when «@бюд» arrived at once: paste, fast typing).
                self.popover_anchor = self.ctl.query_rect('@').or_else(|| self.ctl.caret_rect()).map(|r| r.origin.x);
            }
        }
        let id = self.id;
        self.searcher.request(&self.svc.vault, &self.svc.index, query, move |results| {
            hop(id, move |m| {
                if let Some(Popover::Mention { query, results: r, selected }) = &mut m.popover {
                    if *query == results.query {
                        *selected = (*selected).min(results.len().saturating_sub(1));
                        *r = results;
                        invalidate();
                    }
                }
            });
        });
        invalidate();
    }

    /// Composer keys (before the field handles them). The caller performs `InsertMention` with the
    /// controller after releasing the borrow.
    pub fn composer_key(&mut self, ev: &KeyEvent) -> KeyOutcome {
        let plain = ev.modifiers == Modifiers::NONE;
        let Some(key) = ev.key else { return KeyOutcome::Ignored };
        if let Some(pop) = &mut self.popover {
            let len = match pop {
                Popover::Mention { results, .. } => results.len(),
                Popover::Slash { items, .. } => items.len(),
                Popover::Scope { folders, .. } => folders.len(),
                Popover::HeaderMenu => 0,
            };
            let sel = match pop {
                Popover::Mention { selected, .. } | Popover::Slash { selected, .. } | Popover::Scope { selected, .. } => Some(selected),
                Popover::HeaderMenu => None,
            };
            match (key, sel) {
                (KeyCode::DownArrow, Some(s)) if len > 0 => {
                    *s = (*s + 1) % len;
                    invalidate();
                    return KeyOutcome::Handled;
                }
                (KeyCode::UpArrow, Some(s)) if len > 0 => {
                    *s = (*s + len - 1) % len;
                    invalidate();
                    return KeyOutcome::Handled;
                }
                (KeyCode::Return | KeyCode::Tab, Some(s)) if plain || key == KeyCode::Return => {
                    let i = *s;
                    return self.pick(i);
                }
                (KeyCode::Escape, _) => {
                    self.escape();
                    return KeyOutcome::Handled;
                }
                _ => {}
            }
        }
        match key {
            // Handle unmodified Return here, after autocomplete and before
            // NSTextView starts interpreting commands. The native composer
            // bypasses this hook while an input method has marked text.
            KeyCode::Return if plain => {
                self.send();
                KeyOutcome::Handled
            }
            KeyCode::UpArrow if plain && self.composer.value.get().is_empty() && self.composer.attachments.is_empty() => {
                if self.edit_last() { KeyOutcome::Handled } else { KeyOutcome::Ignored }
            }
            KeyCode::Escape => {
                if self.escape() { KeyOutcome::Handled } else { KeyOutcome::Ignored }
            }
            _ => KeyOutcome::Ignored,
        }
    }

    /// Picks row `i` of the open popover.
    pub fn pick(&mut self, i: usize) -> KeyOutcome {
        match self.popover.clone() {
            Some(Popover::Mention { query, results, .. }) => {
                let Some(item) = results.get(i).cloned() else { return KeyOutcome::Handled };
                self.popover = None;
                self.searcher.cancel();
                invalidate();
                if self.composer.mention_count() >= MAX_MENTIONS {
                    self.toast(t(Key::ChatComposerMentionLimit), true);
                    return KeyOutcome::Handled;
                }
                let kind = match item.mention {
                    Mention::Note(_) => "note",
                    Mention::Folder(_) => "folder",
                    Mention::Tag(_) => "tag",
                };
                let token = Token::new(token_id(&item.mention), mention_label(&item.mention), kind);
                KeyOutcome::InsertMention { chars: query.chars().count() + 1, token }
            }
            Some(Popover::Slash { items, .. }) => {
                let Some(spec) = items.get(i).copied() else { return KeyOutcome::Handled };
                self.popover = None;
                match slash::command_of(&spec) {
                    Some(cmd) => {
                        self.composer.clear();
                        self.run_slash(cmd);
                    }
                    None => self.composer.value.set(ComposerValue::plain(format!("/{} ", spec.name()))),
                }
                invalidate();
                KeyOutcome::Handled
            }
            Some(Popover::Scope { folders, .. }) => {
                if let Some(f) = folders.get(i).cloned() {
                    self.set_scope(Scope::Folder(f));
                }
                KeyOutcome::Handled
            }
            _ => KeyOutcome::Handled,
        }
    }

    // ---- slash commands ----

    pub fn run_slash(&mut self, cmd: SlashCommand) {
        match cmd {
            SlashCommand::New => self.new_chat(),
            SlashCommand::Compact => {
                if !self.persisted || self.is_running() {
                    return;
                }
                let session = self.session;
                let pipe = self.pipe(session);
                (self.svc.hooks.before_send)();
                let handle = self.svc.agent.compact(session, self.workspace(), pipe.sink());
                self.begin_answer(session, handle, pipe);
            }
            SlashCommand::Summary => {
                let (_, note) = (self.svc.hooks.location)();
                let note = match &self.scope {
                    Scope::Note(p) => Some(p.clone()),
                    _ => note,
                };
                match note {
                    Some(n) => {
                        let text = fill(t(Key::ChatSlashSummaryPrompt), &[("title", n.stem())]);
                        self.send_input(UserInput { text, attachments: vec![Attachment::Mention { mention: Mention::Note(n) }] });
                    }
                    None => self.toast(t(Key::ChatSlashNoNote), true),
                }
            }
            SlashCommand::Find(q) => self.send_input(UserInput::text(fill(t(Key::ChatSlashFindPrompt), &[("q", &q)]))),
            SlashCommand::Today => self.send_input(UserInput::text(t(Key::ChatSlashTodayPrompt))),
            SlashCommand::Yesterday => self.send_input(UserInput::text(t(Key::ChatSlashYesterdayPrompt))),
            SlashCommand::Note => {
                let last = self.messages.borrow().last_answer().filter(|m| !m.text.trim().is_empty()).map(|m| m.id);
                match last {
                    Some(id) => self.insert_into_note(id, InsertMode::NewNote),
                    None => self.toast(t(Key::ChatSlashNoAnswer), true),
                }
            }
            SlashCommand::Scope => self.open_scope_picker(),
            SlashCommand::Model => self.model_menu_open.set(true),
        }
        invalidate();
    }

    // ---- chats ----

    fn start_draft(&mut self) {
        self.session = SessionId::new();
        self.persisted = false;
        self.title.clear();
        self.editing = None;
        self.dock = None;
        self.popover = None;
        self.renaming = None;
        self.running = None;
        self.scope_auto = true;
        let (cwd, note) = (self.svc.hooks.location)();
        self.scope = scope_for_location(&cwd, note.as_ref());
        self.context_usage = ContextUsage::default();
        self.rail.active = None;
        {
            let mut list = self.messages.borrow_mut();
            list.replace_all(Vec::new());
            list.set_running(None);
        }
        if let Some(v) = &self.voice {
            v.cancel();
        }
    }

    /// «+ Новый чат», ⌘N, `/новая`.
    pub fn new_chat(&mut self) {
        self.dismiss_rail_overlay();
        self.start_draft();
        self.composer.clear();
        self.composer_focus.set(true);
        invalidate();
    }

    /// Opens a stored chat (rail row): messages load on a worker; ≤ 8 ms main.
    pub fn open_session(&mut self, id: SessionId) {
        if id == self.session && self.persisted {
            self.dismiss_rail_overlay();
            return;
        }
        let Some(meta) = self.svc.agent.sessions().meta(id) else { return };
        if let Some(v) = &self.voice {
            v.cancel();
        }
        self.session = id;
        self.persisted = true;
        self.title = meta.title.clone();
        self.scope = context_to_scope(&self.svc.vault, &meta.context);
        self.scope_auto = false;
        self.editing = None;
        self.popover = None;
        self.renaming = None;
        self.dock = None;
        self.rail.active = Some(id);
        self.running = self.turns.get(&id).filter(|t| t.live).map(|t| t.handle.clone());
        self.context_usage = ContextUsage::default();
        self.composer.clear();
        self.load_session(id);
        self.refresh_usage();
        self.dismiss_rail_overlay();
        invalidate();
    }

    /// Loads the messages of `id` off main and swaps them in (stale loads dropped).
    fn load_session(&mut self, id: SessionId) {
        self.load_generation += 1;
        let generation = self.load_generation;
        let (agent, panel) = (self.svc.agent.clone(), self.id);
        std::thread::spawn(move || {
            let msgs = agent.sessions().load_arc(id).map(|s| s.messages.clone()).unwrap_or_default();
            hop(panel, move |m| {
                if m.load_generation != generation || m.session != id {
                    return;
                }
                let mut list = m.messages.borrow_mut();
                list.replace_all(msgs);
                // A running answer streams on: show its current fold.
                if let Some(slot) = m.turns.get(&id).filter(|t| t.live) {
                    let mut msg = slot.pipe.st.lock().unwrap().folder.message().clone();
                    msg.id = slot.answer;
                    list.upsert(msg, None);
                    list.set_running(Some(slot.answer));
                    if let Some((cid, op)) = slot.pipe.pending_confirm() {
                        drop(list);
                        m.dock = Some(Dock::Confirm { session: id, id: cid, op });
                    }
                } else {
                    list.set_running(None);
                }
                invalidate();
            });
        });
    }

    /// 1.x per-context «✦ ask» on a sidebar file/folder: the most recent chat with that scope, or a
    /// new one with it.
    pub fn open_for_scope(&mut self, ctx: ChatContext) {
        let found = self
            .svc
            .agent
            .sessions()
            .list(self.svc.vault.root())
            .into_iter()
            .filter(|s| same_context(&s.context, &ctx))
            .max_by_key(|s| s.updated_at)
            .map(|s| s.id);
        match found {
            Some(id) => self.open_session(id),
            None => {
                self.new_chat();
                self.scope = context_to_scope(&self.svc.vault, &ctx);
                self.scope_auto = false;
            }
        }
        invalidate();
    }

    /// Search palette «Спросить Sage» (1.x askVault): new chat over the whole vault, sent at once.
    pub fn ask(&mut self, query: String) {
        self.new_chat();
        self.scope = Scope::Vault;
        self.scope_auto = false;
        self.send_input(UserInput::text(query));
    }

    /// Vault switch: running turns stop, the rail shows the new vault's chats (per-vault isolation).
    pub fn set_vault(&mut self, vault: Vault, index: SearchIndex) {
        for id in self.turns.keys().copied().collect::<Vec<_>>() {
            self.svc.agent.cancel_running(id);
        }
        self.turns.clear();
        self.svc.vault = vault;
        self.svc.index = index;
        self.start_draft();
        self.composer.clear();
        self.rail.refresh(&self.svc.agent, self.svc.vault.root());
        invalidate();
    }

    pub fn rename_session(&mut self, id: SessionId, title: &str) {
        let title = title.trim();
        if !title.is_empty() {
            self.svc.agent.sessions().rename(id, title);
            if id == self.session {
                self.title = title.to_owned();
            }
        }
        self.renaming = None;
        invalidate();
    }

    pub fn begin_rename(&mut self, id: SessionId) {
        let title = self.svc.agent.sessions().meta(id).map(|m| m.title).unwrap_or_default();
        self.rename_text.set(title);
        self.renaming = Some(id);
        self.popover = None;
        invalidate();
    }

    pub fn commit_rename(&mut self) {
        if let Some(id) = self.renaming {
            let t = self.rename_text.get();
            self.rename_session(id, &t);
        }
    }

    pub fn toggle_pin(&mut self, id: SessionId) {
        let pinned = self.svc.agent.sessions().meta(id).is_some_and(|m| m.pinned);
        self.svc.agent.sessions().set_pinned(id, !pinned);
        self.popover = None;
        invalidate();
    }

    /// Delete asks first (dock «Удалить чат …?»).
    pub fn request_delete(&mut self, id: SessionId) {
        let title = self.svc.agent.sessions().meta(id).map(|m| m.title).unwrap_or_default();
        self.popover = None;
        self.dock = Some(Dock::DeleteChat { id, title });
        invalidate();
    }

    pub fn resolve_delete(&mut self, approve: bool) {
        let Some(Dock::DeleteChat { id, .. }) = self.dock.take() else { return };
        if approve {
            self.svc.agent.cancel_running(id);
            self.turns.remove(&id);
            self.svc.agent.sessions().delete(id);
            if id == self.session {
                self.start_draft();
            }
            self.rail.refresh(&self.svc.agent, self.svc.vault.root());
        }
        invalidate();
    }

    // ---- rail ----

    /// ☰ / ⌘⇧H (remembered in `sage.chat.railOpen`).
    pub fn toggle_rail(&mut self) {
        self.set_rail_visible(!self.rail.open);
        Settings.set_chat_rail_open(self.rail.open);
    }

    pub(super) fn dismiss_rail_overlay(&mut self) {
        if self.rail.overlay {
            self.set_rail_visible(false);
        }
    }

    fn set_rail_visible(&mut self, open: bool) {
        if self.rail.open == open {
            return;
        }
        self.rail.open = open;
        self.rail.generation = self.rail.generation.wrapping_add(1);
        self.rail.sliding = !self.reduce_motion.unwrap_or_else(kit_platform::workspace::reduce_motion);
        if !open {
            self.rail_hover = None;
            self.rail.search_focus.set_if_changed(false);
        }
        if self.rail.sliding {
            let (id, generation) = (self.id, self.rail.generation);
            let finish = Duration::from_secs_f64(super::super::rail::RAIL_DURATION + 0.035);
            run_on_main_after(finish, move || with_panel(id, move |m| {
                if m.rail.generation == generation {
                    m.rail.sliding = false;
                    if !m.rail.open { invalidate(); }
                }
            }));
        }
        invalidate();
    }

    /// ⌘K: open the rail and focus its search.
    pub fn focus_rail_search(&mut self) {
        if !self.rail.open {
            self.toggle_rail();
        }
        self.rail.search_focus.set(true);
    }

    /// Rail search text changed: title filter at once, message-text search on a worker.
    pub fn rail_query_changed(&mut self) {
        let q = self.rail.query.get();
        self.rail.cancel.cancel();
        if q.trim().is_empty() {
            self.rail.set_hits(None);
            invalidate();
            return;
        }
        let cancel = CancelToken::new();
        self.rail.cancel = cancel.clone();
        let (agent, root, panel) = (self.svc.agent.clone(), self.svc.vault.root().to_path_buf(), self.id);
        std::thread::spawn(move || {
            let hits: Vec<SessionId> = agent.sessions().search(&root, &q, &cancel).into_iter().map(|h| h.id).collect();
            if cancel.is_cancelled() {
                return;
            }
            hop(panel, move |m| {
                if m.rail.query.get() == q {
                    m.rail.set_hits(Some(hits));
                    invalidate();
                }
            });
        });
    }

    /// Rail rows to show: metas filtered by the search hits.
    pub fn rail_rows(&self) -> Vec<SessionMeta> {
        match &self.rail.hits {
            None => self.rail.metas.clone(),
            Some(h) => self.rail.metas.iter().filter(|m| h.contains(&m.id)).cloned().collect(),
        }
    }

    // ---- voice ----

    /// 🎙: start / stop dictation (overlay over the chat while active).
    pub fn toggle_voice(&mut self) {
        if let Some(v) = self.voice.clone() {
            let text = self.composer.value.get().text;
            v.toggle(&text);
            invalidate();
        }
    }

    pub fn voice_active(&self) -> bool {
        self.voice.as_ref().is_some_and(|v| v.shows_overlay())
    }

    // ---- engine ----

    pub fn set_think_longer(&mut self, on: bool) {
        self.svc.engines.set_think_longer(on);
        self.composer.think_longer = on;
        invalidate();
    }

    /// Composer «Думать дольше» chip visibility: cloud engine with a key (hidden for На Mac).
    pub fn think_longer_available(&self) -> bool {
        self.engine.think_longer_available()
    }

    /// Context ring fraction 0…1.
    pub fn usage_fraction(&self) -> f64 {
        let ContextUsage { used, limit } = self.context_usage;
        if limit == 0 { 0.0 } else { (f64::from(used) / f64::from(limit)).clamp(0.0, 1.0) }
    }

    /// Ring tooltip «Использовано 34 % контекста · …».
    pub fn usage_tooltip(&self) -> String {
        let p = (self.usage_fraction() * 100.0).round() as i64;
        fill(t(Key::ChatContextUsage), &[("p", &p.to_string())])
    }

    pub fn undo_prev_body(notes: usize) -> String {
        plural(Key::ChatUndoPrevBody, notes as i64)
    }
}

impl TurnPipe {
    fn pending_confirm(&self) -> Option<(String, PendingOp)> {
        let st = self.st.lock().unwrap();
        st.folder.message().parts.iter().rev().find_map(|p| match p {
            sage_ai::Part::Confirm { id, op, state: sage_ai::ConfirmState::Pending } => Some((id.clone(), op.clone())),
            _ => None,
        })
    }
}

impl ChatPanelModel {
    /// Tears the panel down (window closed / app quit / tests): stops its turns, drops the store,
    /// engine and speech subscriptions and the key monitor, so a lingering view tree can't act.
    pub fn dispose(&mut self) {
        for id in self.turns.keys().copied().collect::<Vec<_>>() {
            self.svc.agent.cancel_running(id);
        }
        self.turns.clear();
        self.visible = false;
        self._subs.clear();
        let id = self.id;
        PANELS.with(|p| {
            if let Ok(mut p) = p.try_borrow_mut() {
                p.remove(&id);
            }
        });
    }
}

impl Drop for ChatPanelModel {
    fn drop(&mut self) {
        let id = self.id;
        PANELS.with(|p| {
            if let Ok(mut p) = p.try_borrow_mut() {
                p.remove(&id);
            }
        });
    }
}

#[cfg(test)]
mod move_pairs_tests {
    use super::*;

    fn rel(s: &str) -> RelPath {
        RelPath::new(s).unwrap()
    }

    fn record(op: ChangeOp, path: &str, from: Option<&str>, also: &[&str]) -> ChangeRecord {
        ChangeRecord {
            id: ChangeId("t/1".into()),
            op,
            path: rel(path),
            from: from.map(rel),
            also: also.iter().map(|p| rel(p)).collect(),
            diff: None,
            call_id: "c".into(),
            turn: None,
            journaled: true,
        }
    }

    #[test]
    fn rename_is_one_pair_and_undo_reverses() {
        let c = record(ChangeOp::Rename, "Renamed", Some("Alpha"), &[]);
        assert_eq!(move_pairs(&c, None), vec![(rel("Alpha"), rel("Renamed"))]);
        assert_eq!(undo_moves([&c]), vec![vec![(rel("Renamed"), rel("Alpha"))]]);
    }

    #[test]
    fn multi_move_uses_result_then_also() {
        // Two items into Dest, plus a link rewrite of an unrelated note; `also` = touched minus main/from.
        let also = ["B/two.md", "Dest/two.md", "Other/x.md"];
        let c = record(ChangeOp::Move, "Dest/one.md", Some("A/one.md"), &also);
        let result = serde_json::json!({"moved": [{"from": "A/one.md", "path": "Dest/one.md"}, {"from": "B/two.md", "path": "Dest/two.md"}]});
        let want = vec![(rel("A/one.md"), rel("Dest/one.md")), (rel("B/two.md"), rel("Dest/two.md"))];
        assert_eq!(move_pairs(&c, Some(&result)), want);
        assert_eq!(move_pairs(&c, None), want, "recovered from the record (undo of a stored change)");
    }

    #[test]
    fn writes_are_not_moves_and_undo_is_newest_first() {
        let edit = record(ChangeOp::Edit, "a.md", None, &[]);
        assert!(move_pairs(&edit, None).is_empty());
        let first = record(ChangeOp::Rename, "B", Some("A"), &[]);
        let second = record(ChangeOp::Rename, "C", Some("B"), &[]);
        assert_eq!(undo_moves([&first, &edit, &second]), vec![vec![(rel("C"), rel("B"))], vec![(rel("B"), rel("A"))]]);
    }
}

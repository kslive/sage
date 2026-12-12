//! The chat transcript (specs/06 §3, concept B «Ход работы»): `MessageList` (id-stable rows, a cached
//! view per message, incremental parse of the growing answer, per-message UI state) and
//! `transcript_view` (virtualized `LazyVStack` in a native scroll view, autoscroll + «↓ Новое»,
//! empty state, link routing).
//!
//! **Performance model** (specs/06 §12). Every render re-runs the window's root closure; the transcript
//! keeps that cheap:
//! * only rows near the viewport are built (`ForEach::lazy` in a `LazyVStack`, measured heights cached
//!   by kit-ui per row id);
//! * a finished message's whole view is cached and reused until its generation, UI state, width,
//!   palette or config changes — scrolling a long chat never rebuilds rows that were built once;
//! * a streaming answer re-parses only its last open block ([`ParsedDoc::update`]) and rebuilds only
//!   blocks whose `Rc` changed; earlier blocks reuse their cached views (and Core Text layouts);
//! * highlighting runs on the code worker; only appended glyphs fade in (CA mask ≤ 120 ms) with a
//!   static caret glyph — no main-thread timers.
//!
//! Who feeds it: `ChatPanelModel` (SageChatPanel) folds `AgentEvent`s off main with
//! `sage_ai::MessageFolder`, coalesces to ≤ 30 Hz and calls [`MessageList::upsert`] on main.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use kit_ui::prelude::*;
use sage_ai::{AiEngine, ErrorAction, Message, MessageDelta, MessageId, Part, Role};
use sage_core::localization::{Key, t};
use sage_design::prelude::*;
use sage_tools::ChangeId;
use sage_vault::RelPath;

use super::blocks::{BlockCtx, ChatBlock, LinkKind, ParsedDoc, block_view, clean_href, link_kind, streaming_inline_text};
use super::cards::{answer_actions, empty_state, error_card, header_engine_text, message_header, stopped_line, summary_strip, typing_row, user_bubble};
use super::trace::{Glyph, MsgUi, ToggleFn, TraceCtx, UiToggle, glyph, layout, trace_view};

/// Column width of the transcript (concept B `.col720`).
pub const COLUMN_MAX: f64 = 720.0;
/// Indent of the answer under the ✦ avatar (27 + 10).
pub const ANSWER_INDENT: f64 = 37.0;
/// Gap between messages.
pub const MESSAGE_SPACING: f64 = 18.0;
/// Within this distance of the end the transcript counts as «at the bottom» (keeps following).
pub const BOTTOM_SLACK: f64 = 24.0;
/// New-text fade-in (specs/06 §3.3: ≤ 120 ms).
pub const FADE_IN: f64 = 0.12;
/// Streaming caret glyph (static; drawn as part of the growing text).
pub const CARET: &str = "\u{258F}";

const BOTTOM_ID: &str = "transcript-bottom";

/// Where a click in the transcript leads (`reveal` = ⌘-click / folder rows: reveal in the sidebar).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenTarget {
    /// A Markdown link from an answer (resolved off main by the panel with `sage_core::links`).
    Href(String),
    Note(RelPath),
    Folder(RelPath),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InsertMode {
    AtCursor,
    Append,
    NewNote,
}

/// Kind of the chat scope (empty-state suggestions).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScopeKind {
    Vault,
    Folder,
    Note,
}

type F0<A> = Rc<dyn Fn(A)>;
type F2<A, B> = Rc<dyn Fn(A, B)>;

/// Callbacks into the chat panel (`Default` = no-ops). Copy of answers/user messages is done by the
/// transcript itself (pasteboard); `on_copy` only notifies.
#[derive(Clone)]
pub struct ChatActions {
    pub on_confirm: F2<String, bool>,
    pub on_undo_change: F2<MessageId, ChangeId>,
    pub on_accept_change: F2<MessageId, ChangeId>,
    pub on_undo_turn: F0<MessageId>,
    pub on_regenerate: F2<MessageId, Option<AiEngine>>,
    pub on_edit: F0<MessageId>,
    pub on_copy: F2<MessageId, bool>,
    pub on_insert: F2<MessageId, InsertMode>,
    pub on_retry: F0<MessageId>,
    pub on_answer_locally: F0<MessageId>,
    pub on_error_action: F2<MessageId, ErrorAction>,
    pub on_scope_folder: F0<RelPath>,
    pub on_open: F2<OpenTarget, bool>,
    pub on_pending_click: F0<String>,
    pub on_suggestion: F0<String>,
}

impl Default for ChatActions {
    fn default() -> Self {
        ChatActions {
            on_confirm: Rc::new(|_, _| {}),
            on_undo_change: Rc::new(|_, _| {}),
            on_accept_change: Rc::new(|_, _| {}),
            on_undo_turn: Rc::new(|_| {}),
            on_regenerate: Rc::new(|_, _| {}),
            on_edit: Rc::new(|_| {}),
            on_copy: Rc::new(|_, _| {}),
            on_insert: Rc::new(|_, _| {}),
            on_retry: Rc::new(|_| {}),
            on_answer_locally: Rc::new(|_| {}),
            on_error_action: Rc::new(|_, _| {}),
            on_scope_folder: Rc::new(|_| {}),
            on_open: Rc::new(|_, _| {}),
            on_pending_click: Rc::new(|_| {}),
            on_suggestion: Rc::new(|_| {}),
        }
    }
}

/// Per-render inputs of the transcript.
#[derive(Clone)]
pub struct TranscriptConfig {
    pub actions: Rc<ChatActions>,
    /// Selected engine (empty-state `askBody`).
    pub engine: AiEngine,
    /// Header label of the running answer before its engine is known («отвечает · DeepSeek»).
    pub engine_label: String,
    pub scope: ScopeKind,
    /// Git sync on: answers show their commit hash.
    pub git_on: bool,
    /// A local model is installed («Ответить локально» offered on cloud errors).
    pub local_ready: bool,
}

impl Default for TranscriptConfig {
    fn default() -> Self {
        TranscriptConfig { actions: Rc::new(ChatActions::default()), engine: AiEngine::Local, engine_label: String::new(), scope: ScopeKind::Vault, git_on: false, local_ready: true }
    }
}

impl TranscriptConfig {
    fn key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        (self.engine, &self.engine_label, self.scope, self.git_on, self.local_ready).hash(&mut h);
        Rc::as_ptr(&self.actions).hash(&mut h);
        h.finish()
    }
}

// ------------------------------------------------------------------------------------- MessageList

/// Parsed text parts of one message + cached block views.
#[derive(Default)]
struct Rendered {
    /// `Part::Text` index → parsed doc.
    docs: HashMap<usize, ParsedDoc>,
    /// `(part, block index)` → (block ptr, view key, view).
    blocks: HashMap<(usize, usize), (*const ChatBlock, u64, View)>,
    /// Whole-row view cache.
    row: Option<(u64, View)>,
}

struct Row {
    msg: Rc<Message>,
    generation: u64,
    ui: MsgUi,
    ui_rev: u64,
    summary_open: bool,
    rendered: RefCell<Rendered>,
}

impl Row {
    fn new(msg: Message) -> Row {
        Row { msg: Rc::new(msg), generation: 0, ui: MsgUi::default(), ui_rev: 0, summary_open: false, rendered: RefCell::new(Rendered::default()) }
    }
}

/// Scroll-follow state.
#[derive(Clone, Copy, Debug, Default)]
struct Follow {
    /// Stick to the bottom (user at the bottom).
    on: bool,
    /// Content arrived while not following → «↓ Новое».
    new_content: bool,
    last_offset: f64,
}

/// Main-thread model of the visible chat's messages (owned by `ChatPanelModel`).
pub struct MessageList {
    rows: Vec<Row>,
    index: HashMap<MessageId, usize>,
    ids: Rc<[MessageId]>,
    running: Option<MessageId>,
    /// Bumped on every content change (autoscroll).
    rev: u64,
    follow: Cell<Follow>,
    scrolled_rev: Cell<u64>,
    width: Cell<f64>,
    proxy: ScrollProxy,
    geometry: Cell<Option<ScrollGeometry>>,
    /// Bumped by every chat open: the transcript's scroll view is a new one (opens at the bottom).
    opened: u64,
}

impl Default for MessageList {
    fn default() -> Self {
        warm_answer_fonts();
        MessageList {
            rows: Vec::new(),
            index: HashMap::new(),
            ids: Rc::from(Vec::new()),
            running: None,
            rev: 0,
            follow: Cell::new(Follow { on: true, ..Follow::default() }),
            scrolled_rev: Cell::new(u64::MAX),
            width: Cell::new(COLUMN_MAX),
            proxy: ScrollProxy::new(),
            geometry: Cell::new(None),
            opened: 0,
        }
    }
}

/// Core Text opens the heading fonts and resolves fallback glyphs on first
/// use. Do that once on a worker while the user is composing a question.
/// Layouts stay thread-local. No host, render pass or model is created here.
fn warm_answer_fonts() {
    static START: std::sync::Once = std::sync::Once::new();
    START.call_once(|| {
        let _ = std::thread::Builder::new().name("sage-answer-fonts".into()).spawn(|| {
            objc2::rc::autoreleasepool(|_| {
                let env = Env::new_snapshot(ColorScheme::Dark);
                for font in [
                    SageTextStyle::Ui.font(),
                    sage_design::markdown::heading_font(2),
                    sage_design::markdown::heading_font(1),
                    sage_design::markdown::heading_font(3),
                    Font::system_mono(12.0, FontWeight::Regular),
                ] {
                    let style = kit_ui::text::TextStyle { font, ..kit_ui::text::TextStyle::from_env(&env) };
                    let sample = kit_ui::text::TextSpan { text: format!("Заметки · Note 123 — {CARET}"), ..Default::default() };
                    kit_ui::text::layout_text(&[sample], &style, kit_ui::geometry::Proposal::UNSPECIFIED);
                }
            });
        });
    });
}

impl MessageList {
    fn reindex(&mut self) {
        self.index = self.rows.iter().enumerate().map(|(i, r)| (r.msg.id, i)).collect();
        self.ids = self.rows.iter().map(|r| r.msg.id).collect::<Vec<_>>().into();
    }

    fn changed(&mut self) {
        self.rev += 1;
        let mut f = self.follow.get();
        if !f.on {
            f.new_content = true;
        }
        self.follow.set(f);
        kit_ui::invalidate();
    }

    /// Chat open / switch: every message; a new scroll view that opens at the bottom (only the
    /// rows near the end are built — none at the previous chat's offset).
    pub fn replace_all(&mut self, msgs: Vec<Message>) {
        self.rows = msgs.into_iter().map(Row::new).collect();
        self.running = None;
        self.reindex();
        self.follow.set(Follow { on: true, ..Follow::default() });
        self.geometry.set(None);
        self.opened += 1;
        self.rev += 1;
        kit_ui::invalidate();
    }

    /// Appends `msg`, or replaces the message with the same id (streaming updates). `delta` is the
    /// folder's change set; the list re-parses changed text parts incrementally either way.
    pub fn upsert(&mut self, msg: Message, delta: Option<&MessageDelta>) {
        let _ = delta;
        match self.index.get(&msg.id).copied() {
            Some(i) => {
                let r = &mut self.rows[i];
                r.msg = Rc::new(msg);
                r.generation += 1;
            }
            None => {
                self.rows.push(Row::new(msg));
                self.reindex();
            }
        }
        self.changed();
    }

    /// Removes `id` and every later message (edit & resend).
    pub fn truncate_from(&mut self, id: MessageId) {
        if let Some(i) = self.index.get(&id).copied() {
            self.rows.truncate(i);
            self.reindex();
            self.changed();
        }
    }

    /// Keeps `id`, removes every later message (regenerate).
    pub fn truncate_after(&mut self, id: MessageId) {
        if let Some(i) = self.index.get(&id).copied() {
            self.rows.truncate(i + 1);
            self.reindex();
            self.changed();
        }
    }

    /// The streaming answer (`None` at turn end → the trace folds, animated).
    pub fn set_running(&mut self, id: Option<MessageId>) {
        if self.running == id {
            return;
        }
        let prev = std::mem::replace(&mut self.running, id);
        for m in [prev, id].into_iter().flatten() {
            if let Some(&i) = self.index.get(&m) {
                self.rows[i].generation += 1;
            }
        }
        self.rev += 1;
        animate(|| kit_ui::invalidate());
    }

    pub fn running(&self) -> Option<MessageId> {
        self.running
    }

    pub fn get(&self, id: MessageId) -> Option<&Message> {
        self.index.get(&id).map(|&i| &*self.rows[i].msg)
    }

    pub fn messages(&self) -> impl Iterator<Item = &Message> {
        self.rows.iter().map(|r| &*r.msg)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn last_user(&self) -> Option<&Message> {
        self.messages().filter(|m| m.role == Role::User).last()
    }

    pub fn last_answer(&self) -> Option<&Message> {
        self.messages().filter(|m| m.role == Role::Assistant).last()
    }

    /// Per-message UI state (tests / panel).
    pub fn ui(&self, id: MessageId) -> Option<&MsgUi> {
        self.index.get(&id).map(|&i| &self.rows[i].ui)
    }

    /// Flips a UI toggle (expand/collapse; animated `SageMotion.smooth`).
    pub fn toggle(&mut self, id: MessageId, what: UiToggle) {
        let Some(&i) = self.index.get(&id) else { return };
        let running = self.running == Some(id);
        let r = &mut self.rows[i];
        match what {
            UiToggle::Trace => {
                let l = layout(&r.msg);
                let now = super::trace::trace_expanded(&l, &r.ui, running);
                r.ui.trace_open = Some(!now);
            }
            UiToggle::Node(k) => {
                let l = layout(&r.msg);
                let def = l.nodes.iter().find(|n| n.key == k).map(|n| n.default_open).unwrap_or(false);
                let now = r.ui.nodes.get(&k).copied().unwrap_or(def);
                r.ui.nodes.insert(k, !now);
            }
            UiToggle::DiffAll(k) => {
                if let Some(p) = r.ui.diff_all.iter().position(|x| *x == k) {
                    r.ui.diff_all.remove(p);
                } else {
                    r.ui.diff_all.push(k);
                }
            }
            UiToggle::Details => r.ui.details = !r.ui.details,
        }
        r.ui_rev += 1;
        animate(|| kit_ui::invalidate());
    }

    fn toggle_summary(&mut self, id: MessageId) {
        if let Some(&i) = self.index.get(&id) {
            self.rows[i].summary_open = !self.rows[i].summary_open;
            self.rows[i].ui_rev += 1;
            animate(|| kit_ui::invalidate());
        }
    }

    /// Is the trace of `id` folded into «N шагов ▸» right now?
    pub fn trace_folded(&self, id: MessageId) -> Option<bool> {
        let &i = self.index.get(&id)?;
        let r = &self.rows[i];
        let l = layout(&r.msg);
        (!l.nodes.is_empty()).then(|| !super::trace::trace_expanded(&l, &r.ui, self.running == Some(id)))
    }

    /// Scroll to the bottom and keep following («↓ Новое» click, send).
    pub fn scroll_to_bottom(&self, animated: bool) {
        self.follow.set(Follow { on: true, new_content: false, last_offset: self.follow.get().last_offset });
        let p = self.proxy.clone();
        if animated && !kit_platform::workspace::reduce_motion() {
            with_animation(SageMotion::smooth(), || p.scroll_to(BOTTOM_ID, Some(UnitPoint::BOTTOM)));
        } else {
            p.scroll_to(BOTTOM_ID, Some(UnitPoint::BOTTOM));
        }
        kit_ui::invalidate();
    }

    /// «↓ Новое» shown.
    pub fn has_new_content(&self) -> bool {
        self.follow.get().new_content
    }

    /// Following the bottom.
    pub fn is_following(&self) -> bool {
        self.follow.get().on
    }

    /// Last scroll geometry reported by the transcript's scroll view (tests / QA probes).
    pub fn scroll_geometry(&self) -> Option<ScrollGeometry> {
        self.geometry.get()
    }

    fn on_scroll(&self, g: ScrollGeometry) {
        self.geometry.set(Some(g));
        let before = self.follow.get();
        let mut f = before;
        let bottom = g.offset.y + g.visible_size.height >= g.content_size.height - BOTTOM_SLACK;
        let mut rescroll = false;
        if bottom {
            f.on = true;
            f.new_content = false;
        } else if g.offset.y < f.last_offset - 1.0 {
            // The user scrolled up: stop following.
            f.on = false;
        } else if f.on {
            // Content grew (or rows finished measuring) while following: stay anchored at the end.
            self.proxy.scroll_to(BOTTOM_ID, Some(UnitPoint::BOTTOM));
            rescroll = true;
        }
        f.last_offset = g.offset.y;
        self.follow.set(f);
        // Re-render only when the pill changes or a scroll request waits for the next layout.
        if rescroll || (f.on, f.new_content) != (before.on, before.new_content) {
            kit_ui::invalidate();
        }
    }

    /// Materialized message views of the last render (bench / tests: virtualization check).
    pub fn built_rows(&self) -> usize {
        self.rows.iter().filter(|r| r.rendered.borrow().row.is_some()).count()
    }

    /// Drops every cached view (palette / language change).
    pub fn clear_view_cache(&mut self) {
        for r in &self.rows {
            *r.rendered.borrow_mut() = Rendered::default();
        }
        kit_ui::invalidate();
    }
}

thread_local! {
    static CLIPBOARD_SINK: RefCell<Option<Rc<dyn Fn(&str)>>> = const { RefCell::new(None) };
}

/// Every «Копировать» of the transcript goes through here: the general pasteboard, or the sink set
/// with [`set_clipboard_sink`] (offscreen tests never touch the user's clipboard).
pub fn copy_to_clipboard(s: &str) {
    match CLIPBOARD_SINK.with(|c| c.borrow().clone()) {
        Some(f) => f(s),
        None => {
            kit_platform::pasteboard::set_string(s);
        }
    }
}

pub fn set_clipboard_sink(f: Option<Rc<dyn Fn(&str)>>) {
    CLIPBOARD_SINK.with(|c| *c.borrow_mut() = f);
}

fn animate(f: impl FnOnce()) {
    if kit_platform::workspace::reduce_motion() {
        without_animation(f)
    } else {
        with_animation(SageMotion::smooth(), f)
    }
}

// ------------------------------------------------------------------------------------------- views

fn hash_of<T: Hash>(v: &T) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// Answer blocks of the text parts, reusing cached block views; the last block of a running answer
/// gets the caret and the fade-in.
fn answer_blocks(p: &ThemePalette, row: &Row, parts: &[usize], running: bool, width: f64) -> Vec<View> {
    let mut rd = row.rendered.borrow_mut();
    let Rendered { docs, blocks, .. } = &mut *rd;
    let mut out: Vec<View> = Vec::new();
    let n_parts = parts.len();
    for (pi, &part) in parts.iter().enumerate() {
        let Some(Part::Text { markdown }) = row.msg.parts.get(part) else { continue };
        let doc = docs.entry(part).or_default();
        doc.update(markdown);
        let nb = doc.blocks.len();
        for (bi, b) in doc.blocks.iter().enumerate() {
            let tail = running && pi + 1 == n_parts && bi + 1 == nb;
            let stream_key = (running && matches!(**b, ChatBlock::Code { closed: false, .. })).then(|| hash_of(&(row.msg.id, part, bi)));
            let key = hash_of(&(p.key(), (width * 2.0) as i64, tail, stream_key, out.is_empty()));
            let ptr = Rc::as_ptr(b);
            let cached = blocks.get(&(part, bi)).filter(|(bp, k, _)| *bp == ptr && *k == key).map(|(_, _, v)| v.clone());
            let v = match cached {
                Some(v) => v,
                None => {
                    let cx = BlockCtx { is_first: out.is_empty(), width, stream_key };
                    let v = if tail { tail_block(p, b, &cx) } else { block_view(p, b, &cx) };
                    let v = v.id((part, bi));
                    blocks.insert((part, bi), (ptr, key, v.clone()));
                    v
                }
            };
            out.push(v);
        }
    }
    out
}

/// A suffix reveal leaves the old glyphs and the paragraph geometry untouched.
fn tail_block(p: &ThemePalette, b: &ChatBlock, cx: &BlockCtx) -> View {
    let caret = |text: &str| streaming_inline_text(text) + Text::verbatim(CARET).foreground(p.ac);
    let v = match b {
        ChatBlock::Paragraph(s) => caret(s).sage_type(SageTextStyle::Ui).foreground(p.tx).line_spacing(4.0).text_selection(true),
        _ => block_view(p, b, cx),
    };
    if kit_platform::workspace::reduce_motion() {
        v
    } else {
        v.fade_appended_text(FADE_IN, CARET.chars().next())
    }
}

fn row_key(p: &ThemePalette, row: &Row, running: bool, width: f64, cfg_key: u64) -> u64 {
    hash_of(&(row.generation, row.ui_rev, running, p.key(), (width * 2.0) as i64, cfg_key))
}

fn assistant_view(p: &ThemePalette, list: &MessageList, row: &Row, cfg: &TranscriptConfig, toggle: &ToggleFn) -> View {
    let msg = &row.msg;
    let running = list.running == Some(msg.id);
    let width = list.width.get();
    let l = layout(msg);
    let mut col: Vec<View> = Vec::new();
    // The compaction strip is drawn by `row_view` (above the question when there is one).
    let nothing_yet = l.nodes.is_empty() && l.answer.iter().all(|&i| matches!(msg.parts.get(i), Some(Part::Text { markdown }) if markdown.trim().is_empty())) && l.error.is_none();
    if running && nothing_yet {
        col.push(typing_row(p));
        return VStack::new(col).alignment(HAlign::Leading).spacing(0.0).into_view();
    }
    let error = l.error.and_then(|i| match msg.parts.get(i) {
        Some(Part::Error { error, details }) => Some((error.clone(), details.clone())),
        _ => None,
    });
    let has_text = !l.answer.is_empty();
    col.push(message_header(p, &header_engine_text(msg, running, &cfg.engine_label), error.is_some() && !has_text && l.nodes.is_empty()));
    let tcx = TraceCtx { p, msg, ui: &row.ui, running, actions: &cfg.actions, toggle };
    if let Some(tr) = trace_view(&tcx, &l) {
        col.push(tr);
    }
    let answer_w = (width - ANSWER_INDENT).max(160.0);
    let blocks = answer_blocks(p, row, &l.answer, running, answer_w);
    if !blocks.is_empty() {
        col.push(VStack::new(blocks).alignment(HAlign::Leading).spacing(12.0).padding_insets(EdgeInsets { top: 8.0, leading: ANSWER_INDENT, bottom: 0.0, trailing: 0.0 }).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)));
    }
    if let Some((e, details)) = &error
        && let Some(card) = error_card(p, msg.id, e, details.as_deref(), cfg.local_ready, row.ui.details, &cfg.actions, toggle)
    {
        col.push(card.padding_insets(EdgeInsets { top: 4.0, leading: ANSWER_INDENT, bottom: 0.0, trailing: 0.0 }));
    }
    if l.stopped {
        col.push(stopped_line(p).padding_insets(EdgeInsets { top: 6.0, leading: ANSWER_INDENT, bottom: 0.0, trailing: 0.0 }));
    }
    if !running && (has_text || l.stopped) {
        col.push(answer_actions(p, msg, cfg.git_on, &cfg.actions).padding_insets(EdgeInsets { top: 8.0, leading: ANSWER_INDENT - 6.0, bottom: 0.0, trailing: 0.0 }));
    }
    VStack::new(col).alignment(HAlign::Leading).spacing(0.0).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
}

/// One message as the transcript draws it (tests: streaming vs final pixel parity; bench).
pub fn message_view(list: &Rc<RefCell<MessageList>>, id: MessageId, cfg: &TranscriptConfig) -> View {
    row_view(&palette(), list, id, cfg)
}

/// The answer whose compaction marker (`Part::Summary`) row `i` draws: an answer's strip sits above
/// the user message right before it (mockup: strip, question, answer); an answer with no question
/// right before it draws its own.
fn strip_owner(list: &MessageList, i: usize) -> Option<usize> {
    let row = list.rows.get(i)?;
    match row.msg.role {
        Role::User => list.rows.get(i + 1).filter(|n| n.msg.role == Role::Assistant && n.msg.summary().is_some()).map(|_| i + 1),
        Role::Assistant => (row.msg.summary().is_some() && (i == 0 || list.rows[i - 1].msg.role != Role::User)).then_some(i),
    }
}

fn row_view(p: &ThemePalette, list_rc: &Rc<RefCell<MessageList>>, id: MessageId, cfg: &TranscriptConfig) -> View {
    let list = list_rc.borrow();
    let Some(&i) = list.index.get(&id) else { return EmptyView::new().into_view() };
    let row = &list.rows[i];
    let running = list.running == Some(id);
    let strip = strip_owner(&list, i).and_then(|o| {
        let r = &list.rows[o];
        r.msg.summary().map(|(n, text)| (r.msg.id, n, text, r.summary_open))
    });
    let key = hash_of(&(row_key(p, row, running, list.width.get(), cfg.key()), strip.map(|(_, n, text, open)| (n, hash_of(&text), open))));
    if let Some((k, v)) = &row.rendered.borrow().row
        && *k == key
    {
        return v.clone();
    }
    let body = match row.msg.role {
        Role::User => user_bubble(p, &row.msg, &cfg.actions),
        Role::Assistant => {
            let weak = Rc::downgrade(list_rc);
            let toggle: ToggleFn = Rc::new(move |m, what| {
                if let Some(l) = weak.upgrade() {
                    l.borrow_mut().toggle(m, what);
                }
            });
            assistant_view(p, &list, row, cfg, &toggle)
        }
    };
    let v = match strip {
        Some((owner, n, text, open)) => {
            let weak = Rc::downgrade(list_rc);
            let on_toggle: Rc<dyn Fn()> = Rc::new(move || {
                if let Some(l) = weak.upgrade() {
                    l.borrow_mut().toggle_summary(owner);
                }
            });
            let gap = if row.msg.role == Role::User { MESSAGE_SPACING } else { 10.0 };
            VStack::new(views![summary_strip(p, n, text, open, on_toggle), body]).alignment(HAlign::Leading).spacing(gap).into_view()
        }
        None => body,
    };
    row.rendered.borrow_mut().row = Some((key, v.clone()));
    v
}

/// «↓ Новое» pill (`NewContentPill`).
fn new_content_pill(p: &ThemePalette, list: &Rc<RefCell<MessageList>>) -> View {
    let l = list.clone();
    Button::new(
        move || l.borrow().scroll_to_bottom(true),
        HStack::new(views![glyph(Glyph::Down, 12.0, p.tx), Text::verbatim(t(Key::ChatNewContent)).font(sage_font(12.0, FontWeight::Medium)).foreground(p.tx)])
            .spacing(5.0)
            .padding_edges(Edges::HORIZONTAL, 12.0)
            .frame(FrameSpec::new().height(28.0))
            .background(Capsule::new().fill(p.bg2))
            .overlay(Capsule::new().stroke_border(p.bd2, 1.0))
            .sage_elevation(p),
    )
    .button_style(ButtonStyle::Plain)
    .transition(Transition::opacity())
    .id("new-content")
}

/// The transcript (fills the space it is given; column ≤ 720 centred).
pub fn transcript_view(list: Rc<RefCell<MessageList>>, cfg: TranscriptConfig) -> View {
    transcript_column(list, cfg, COLUMN_MAX)
}

/// All text and the composer use the same measure while history slides in and out.
pub(super) fn transcript_column(list: Rc<RefCell<MessageList>>, cfg: TranscriptConfig, column_max: f64) -> View {
    let p = palette();
    let (empty, ids, proxy, pill, opened) = {
        let l = list.borrow();
        let running_empty = l.running.is_some();
        (l.rows.is_empty() && !running_empty, l.ids.clone(), l.proxy.clone(), l.follow.get().new_content, l.opened)
    };
    if empty {
        let a = cfg.actions.clone();
        return empty_state(&p, cfg.engine, cfg.scope, Rc::new(move |s| (a.on_suggestion)(s)));
    }
    {
        // Keep following the bottom as content grows.
        let l = list.borrow();
        if l.follow.get().on && l.scrolled_rev.get() != l.rev {
            l.scrolled_rev.set(l.rev);
            proxy.scroll_to(BOTTOM_ID, Some(UnitPoint::BOTTOM));
        }
    }
    let (l2, cfg2) = (list.clone(), cfg.clone());
    let rows = ForEach::lazy(ids, |id| *id, move |id| row_view(&p, &l2, *id, &cfg2));
    let content = VStack::new(views![
        LazyVStack::new(vec![rows]).alignment(HAlign::Leading).spacing(MESSAGE_SPACING),
        Color::CLEAR.frame(FrameSpec::new().height(1.0)).id(BOTTOM_ID),
    ])
    .spacing(0.0)
    .frame(FrameSpec::new().max_width(column_max).alignment(Alignment::LEADING))
    .frame(FrameSpec::new().max_width(f64::INFINITY))
    .padding_insets(EdgeInsets { top: 24.0, leading: 22.0, bottom: 16.0, trailing: 22.0 });
    let actions = cfg.actions.clone();
    let content = content
        .link_color(p.ac)
        .on_open_link(move |href, m| {
            let h = clean_href(href).to_string();
            (actions.on_open)(OpenTarget::Href(h), m.contains(Modifiers::COMMAND))
        })
        .link_help(|href| match link_kind(href) {
            LinkKind::External => None,
            _ => Some(clean_href(href).to_string()),
        });
    let (ls, lw) = (list.clone(), list.clone());
    let scroll = ScrollView::vertical(content)
        .lazy_margin(400.0)
        .shows_indicators(true)
        .reader(&proxy)
        .on_scroll(move |g| ls.borrow().on_scroll(g))
        .default_anchor(UnitPoint::BOTTOM)
        .on_geometry_change(move |s| {
            let w = (s.width - 44.0).clamp(200.0, column_max);
            let l = lw.borrow();
            if (l.width.get() - w).abs() > 0.5 {
                l.width.set(w);
                kit_ui::invalidate();
            }
        })
        .id(("transcript", opened));
    ZStack::new(views![scroll, pill.then(|| new_content_pill(&p, &list).padding_edges(Edges::BOTTOM, 12.0))])
        .alignment(Alignment::BOTTOM)
        .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
        .into_view()
}

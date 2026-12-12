//! Message chrome of the transcript (specs/06 §3–§9, concept B + kept 1.1.0 parts):
//! `FileChangeCard` (compact unified diff with line numbers and word-level marks, «Отменить» /
//! «Принять»), the error card with its actions («Повторить», «Ответить локально», …, «Подробности»),
//! `MessageHeader` (✦ · engine · model · time, «локально вместо GLM»), `AnswerActions` (copy, ↻ ▾,
//! «В заметку ▾», «Отменить изменения ответа», commit hash), the compaction `SummaryStrip`, the 1.1.0
//! user bubble (accent, 480, radii 14/14/4/14) and typing row, the empty state with per-engine
//! `askBody`.

use std::rc::Rc;

use kit_ui::prelude::*;
use sage_ai::{AgentError, AiEngine, ChangeState, ErrorAction, Message, MessageId};
use sage_core::localization::{AppLanguage, Key, fill, language, plural, t};
use sage_design::prelude::*;
use sage_tools::{ChangeOp, ChangeRecord, DiffKind, DiffLine};

use super::trace::{Glyph, ToggleFn, UiToggle, glyph};
use super::transcript::{ChatActions, InsertMode, ScopeKind, copy_to_clipboard};

/// Diff lines shown before «Показать все» (specs/06 §4.3).
pub const DIFF_PREVIEW_LINES: usize = 12;

/// Mockup `.btn`: (height, horizontal padding).
pub const BTN: (f64, f64) = (28.0, 12.0);
/// Mockup `.filec-h .btn` (change-card header buttons).
pub const CARD_BTN: (f64, f64) = (26.0, 10.0);

fn btn_label(p: &ThemePalette, g: Option<Glyph>, title: &str, primary: bool, danger: bool, (height, pad): (f64, f64)) -> View {
    let fg = if primary { p.on_accent } else if danger { Color::WHITE } else { p.tx2 };
    let bg = if primary { p.ac } else if danger { p.error } else { Color::CLEAR };
    HStack::new(views![g.map(|g| glyph(g, 13.0, fg)), Text::verbatim(title).font(sage_font(12.0, if primary { FontWeight::Semibold } else { FontWeight::Medium })).foreground(fg)])
        .spacing(6.0)
        .padding_edges(Edges::HORIZONTAL, pad)
        .frame(FrameSpec::new().height(height))
        .background(RoundedRectangle::new(Radius::SM).fill(bg))
        .overlay(RoundedRectangle::new(Radius::SM).stroke_border(if primary || danger { Color::CLEAR } else { p.bd }, 1.0))
        // The whole button face takes clicks (a ghost button is mostly transparent).
        .content_shape(Rectangle::new())
}

/// A mockup `.btn` (ghost / primary) of `size` ([`BTN`] / [`CARD_BTN`]).
pub fn chat_button(p: &ThemePalette, g: Option<Glyph>, title: &str, primary: bool, size: (f64, f64), action: impl Fn() + 'static) -> View {
    Button::new(action, btn_label(p, g, title, primary, false, size)).button_style(ButtonStyle::Plain)
}

// --------------------------------------------------------------------------------------- diff card

/// `@@ -a,b +c,d @@` → (old start, new start).
fn hunk_starts(s: &str) -> Option<(u32, u32)> {
    let mut it = s.split_whitespace().skip(1);
    let old = it.next()?.trim_start_matches('-').split(',').next()?.parse().ok()?;
    let new = it.next()?.trim_start_matches('+').split(',').next()?.parse().ok()?;
    Some((old, new))
}

/// Line numbers for diff rows (`None` for hunk rows): new number for context/added, old for removed.
pub fn numbered(lines: &[DiffLine]) -> Vec<Option<u32>> {
    let (mut old, mut new) = (1u32, 1u32);
    lines
        .iter()
        .map(|l| match l.kind {
            DiffKind::Hunk => {
                if let Some((o, n)) = hunk_starts(&l.text) {
                    old = o;
                    new = n;
                }
                None
            }
            DiffKind::Context => {
                let v = new;
                old += 1;
                new += 1;
                Some(v)
            }
            DiffKind::Added => {
                let v = new;
                new += 1;
                Some(v)
            }
            DiffKind::Removed => {
                let v = old;
                old += 1;
                Some(v)
            }
        })
        .collect()
}

/// Word-level change of a removed/added pair: byte ranges of the differing middle (common prefix and
/// suffix trimmed to char boundaries; `None` when the lines share nothing useful).
pub fn word_marks(a: &str, b: &str) -> Option<((usize, usize), (usize, usize))> {
    let pre = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum::<usize>();
    let suf = a[pre..].chars().rev().zip(b[pre..].chars().rev()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum::<usize>();
    let (ae, be) = (a.len() - suf, b.len() - suf);
    if pre == 0 && suf == 0 {
        return None;
    }
    Some(((pre, ae.max(pre)), (pre, be.max(pre))))
}

fn diff_text(s: &str, color: Color) -> Text {
    Text::verbatim(if s.is_empty() { " " } else { s }).font(Font::system_mono(11.5, FontWeight::Regular)).foreground(color)
}

fn diff_row(p: &ThemePalette, l: &DiffLine, n: Option<u32>, mark: Option<(usize, usize)>) -> View {
    let (bg, sign, sign_c, tx_c, mark_bg) = match l.kind {
        DiffKind::Added => (p.ac.opacity(0.12), "+", p.ac, p.tx, p.ac.opacity(0.30)),
        DiffKind::Removed => (p.error.opacity(0.10), "−", p.error, p.tx, p.error.opacity(0.28)),
        DiffKind::Context => (Color::CLEAR, " ", p.tx3, p.tx2, Color::CLEAR),
        DiffKind::Hunk => (Color::CLEAR, "", p.tx3, p.tx3, Color::CLEAR),
    };
    let text: View = match (l.kind, mark) {
        (DiffKind::Hunk, _) => diff_text("⋯", p.tx3).into_view(),
        (_, Some((a, b))) if b > a && l.text.is_char_boundary(a) && l.text.is_char_boundary(b) => HStack::new(views![
            diff_text(&l.text[..a], tx_c).fixed_size(),
            diff_text(&l.text[a..b], tx_c).fixed_size().background(RoundedRectangle::new(3.0).fill(mark_bg)),
            diff_text(&l.text[b..], tx_c).fixed_size(),
        ])
        .spacing(0.0)
        .into_view(),
        _ => diff_text(&l.text, tx_c).fixed_size().into_view(),
    };
    HStack::new(views![
        Text::verbatim(n.map(|n| n.to_string()).unwrap_or_default())
            .font(Font::system_mono(11.5, FontWeight::Regular))
            .foreground(p.tx3)
            .frame(FrameSpec::new().width(30.0).alignment(Alignment::TRAILING))
            .padding_edges(Edges::TRAILING, 8.0),
        Text::verbatim(sign).font(Font::system_mono(11.5, FontWeight::Regular)).foreground(sign_c).frame(FrameSpec::new().width(16.0).alignment(Alignment::LEADING)),
        text,
        Spacer::min_length(0.0),
    ])
    .spacing(0.0)
    .height(21.0)
    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
    .background(bg)
    .clipped()
}

/// Word marks for adjacent removed→added runs, paired line by line (extra lines stay unmarked).
fn pair_marks(lines: &[DiffLine]) -> Vec<Option<(usize, usize)>> {
    let mut marks = vec![None; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if lines[i].kind != DiffKind::Removed {
            i += 1;
            continue;
        }
        let rs = i;
        while i < lines.len() && lines[i].kind == DiffKind::Removed {
            i += 1;
        }
        let as_ = i;
        while i < lines.len() && lines[i].kind == DiffKind::Added {
            i += 1;
        }
        for k in 0..(as_ - rs).min(i - as_) {
            if let Some((m1, m2)) = word_marks(&lines[rs + k].text, &lines[as_ + k].text) {
                marks[rs + k] = Some(m1);
                marks[as_ + k] = Some(m2);
            }
        }
    }
    marks
}

/// `FileChangeCard` (mockup `.filec`): header with path, +N −M, state, «Отменить» / «Принять»; diff.
#[allow(clippy::too_many_arguments)]
pub fn file_change_card(p: &ThemePalette, msg: MessageId, key: u64, change: &ChangeRecord, state: &ChangeState, show_all: bool, actions: &Rc<ChatActions>, toggle: &ToggleFn) -> View {
    let diff = change.diff.clone().unwrap_or_default();
    let reviewable = *state == ChangeState::Applied && change.journaled;
    let path_label = change.path.as_str().to_string();
    let state_text = match state {
        ChangeState::Applied => None,
        ChangeState::Accepted => Some(t(Key::ChatChangeAccepted).to_string()),
        ChangeState::Undone => Some(t(Key::ChatChangeUndone).to_string()),
        ChangeState::UndoRefused { reason } => Some(fill(t(Key::ChatChangeUndoRefused), &[("reason", reason)])),
    };
    let (a1, a2) = (actions.clone(), actions.clone());
    let (c1, c2) = (change.id.clone(), change.id.clone());
    let header_bg = if p.is_dark { p.bg2 } else { p.bg1 };
    let header = HStack::new(views![
        glyph(if change.op == ChangeOp::CreateFolder { Glyph::Folder } else { Glyph::File }, 14.0, p.tx2),
        Text::verbatim(path_label).font(sage_font(12.5, FontWeight::Medium)).foreground(p.tx).line_limit(Some(1)).truncation_mode(TruncationMode::Middle),
        (diff.added > 0).then(|| Text::verbatim(format!("+{}", diff.added)).font(Font::system_mono(12.5, FontWeight::Regular)).foreground(p.ac)),
        (diff.removed > 0).then(|| Text::verbatim(format!("−{}", diff.removed)).font(Font::system_mono(12.5, FontWeight::Regular)).foreground(p.error)),
        state_text.map(|s| Text::verbatim(s).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1))),
        Spacer::min_length(0.0),
        reviewable.then(|| chat_button(p, Some(Glyph::Undo), t(Key::ChatChangeUndo), false, CARD_BTN, move || (a1.on_undo_change)(msg, c1.clone()))),
        reviewable.then(|| chat_button(p, Some(Glyph::Check), t(Key::ChatChangeAccept), true, CARD_BTN, move || (a2.on_accept_change)(msg, c2.clone()))),
    ])
    .alignment(VAlign::Center)
    .spacing(8.0)
    .padding_insets(EdgeInsets { top: 0.0, leading: 12.0, bottom: 0.0, trailing: 8.0 })
    // `.filec-h` is 38 pt including its 1 pt `border-bottom` (the separator row below).
    .height(37.0)
    .max_width_infinity()
    .background(header_bg);

    let mut body: Vec<View> = Vec::new();
    match change.op {
        ChangeOp::Move | ChangeOp::Rename => {
            if let Some(from) = &change.from {
                body.push(Text::verbatim(fill(t(Key::ChatChangeMovedFrom), &[("path", from.as_str())])).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx2).padding_edges(Edges::HORIZONTAL, 12.0).padding_edges(Edges::VERTICAL, 8.0));
            }
        }
        ChangeOp::Delete => {
            for path in std::iter::once(&change.path).chain(change.also.iter()).take(10) {
                body.push(Text::verbatim(path.as_str()).font(Font::system_mono(11.5, FontWeight::Regular)).foreground(p.tx2).padding_edges(Edges::HORIZONTAL, 12.0).frame(FrameSpec::new().height(21.0)));
            }
        }
        _ if !diff.lines.is_empty() => {
            let nums = numbered(&diff.lines);
            let marks = pair_marks(&diff.lines);
            // A leading hunk header is implied by the line numbers.
            let skip = usize::from(diff.lines.first().is_some_and(|l| l.kind == DiffKind::Hunk));
            let rows: Vec<usize> = (skip..diff.lines.len()).collect();
            let shown = if show_all { rows.len() } else { rows.len().min(DIFF_PREVIEW_LINES) };
            let mut lines: Vec<View> = rows[..shown].iter().map(|&i| diff_row(p, &diff.lines[i], nums[i], marks[i])).collect();
            if rows.len() > shown {
                let tg = toggle.clone();
                lines.push(
                    Button::new(
                        move || tg(msg, UiToggle::DiffAll(key)),
                        Text::verbatim(fill(t(Key::ChatChangeShowAll), &[("n", &rows.len().to_string())])).font(sage_font(11.5, FontWeight::Medium)).foreground(p.ac).padding_edges(Edges::HORIZONTAL, 12.0).frame(FrameSpec::new().height(26.0)).content_shape(Rectangle::new()),
                    )
                    .button_style(ButtonStyle::Plain),
                );
            }
            let diff_bg = if p.is_dark { p.bg } else { hex("#FCFCFB") };
            body.push(VStack::new(lines).alignment(HAlign::Leading).spacing(0.0).padding_edges(Edges::VERTICAL, 4.0).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)).background(diff_bg));
        }
        _ => {}
    }
    let mut col = vec![header];
    if !body.is_empty() {
        col.push(Rectangle::new().fill(p.bd).height(1.0));
        col.extend(body);
    }
    VStack::new(col)
        .alignment(HAlign::Leading)
        .spacing(0.0)
        // CSS `border: 1px` outside the header and the diff: inset them so the stroke covers neither.
        .padding(1.0)
        .background(p.bg1)
        .clip_shape(RoundedRectangle::new(Radius::LG))
        .overlay(RoundedRectangle::new(Radius::LG).stroke_border(p.bd, 1.0))
}

// -------------------------------------------------------------------------------------- error card

fn engine_name(e: &AgentError) -> &'static str {
    e.cloud().map(|p| AiEngine::from_cloud(p).display_name()).unwrap_or("")
}

/// Title and body of the error card (`None` for `Cancelled`: a quiet «Остановлено» instead).
pub fn error_texts(e: &AgentError, local_ready: bool) -> Option<(String, Option<String>)> {
    let eng = engine_name(e);
    let f = |k: Key| fill(t(k), &[("engine", eng)]);
    let offline = || Some(if local_ready { t(Key::ChatErrorCloudTimeoutBody) } else { t(Key::ChatErrorOfflineBody) }.to_string());
    Some(match e {
        AgentError::Cancelled => return None,
        AgentError::NoModel => (t(Key::ChatErrorNoModel).into(), Some(t(Key::ChatErrorNoModelBody).into())),
        AgentError::ModelNotDownloaded(_) => (t(Key::ChatErrorModelNotDownloaded).into(), None),
        AgentError::LoadFailed(_) => (t(Key::ChatErrorLoadFailed).into(), None),
        AgentError::OutOfMemory => (t(Key::ChatErrorOutOfMemory).into(), None),
        AgentError::NeedsKey(_) => (f(Key::ChatErrorNeedsKey), None),
        AgentError::CloudAuth(_) => (f(Key::ChatErrorCloudAuth), None),
        AgentError::CloudQuota(_) => (f(Key::ChatErrorCloudQuota), None),
        AgentError::CloudRateLimited(_) => (f(Key::ChatErrorCloudRateLimited), None),
        AgentError::CloudUnreachable(_) => (f(Key::ChatErrorCloudUnreachable), offline()),
        AgentError::CloudTimeout(_) => (f(Key::ChatErrorCloudTimeoutShort), offline()),
        AgentError::CloudServer(_) => (f(Key::ChatErrorCloudServer), None),
        AgentError::CloudContextTooLong(_) => (f(Key::ChatErrorCloudContextTooLong), None),
        AgentError::CloudContentFilter(_) => (f(Key::ChatErrorCloudContentFilter), None),
        AgentError::CloudRequest(..) => (f(Key::ChatErrorCloudRequest), None),
        AgentError::Budget => (t(Key::ChatErrorBudget).into(), None),
        AgentError::EmptyAnswer => (t(Key::ChatErrorEmptyAnswer).into(), None),
        AgentError::Internal(_) => (t(Key::ChatErrorMsg).into(), None),
    })
}

fn action_title(a: ErrorAction) -> (&'static str, Option<Glyph>) {
    match a {
        ErrorAction::Retry => (t(Key::ChatRetry), Some(Glyph::Refresh)),
        ErrorAction::AnswerLocally => (t(Key::ChatErrorAnswerLocally), Some(Glyph::Spark)),
        ErrorAction::ConnectKey(_) => (t(Key::EngineConnect), None),
        ErrorAction::DownloadModel => (t(Key::EngineDownload), Some(Glyph::Down)),
        ErrorAction::OpenSettings => (t(Key::ChatErrorOpenSettings), None),
    }
}

/// Error card (mockup `.errc`, 1.1.0 error bubble colours).
pub fn error_card(p: &ThemePalette, msg: MessageId, e: &AgentError, details: Option<&str>, local_ready: bool, details_open: bool, actions: &Rc<ChatActions>, toggle: &ToggleFn) -> Option<View> {
    let (title, body) = error_texts(e, local_ready)?;
    let mut acts: Vec<View> = Vec::new();
    for (i, a) in e.actions().into_iter().enumerate() {
        // «Ответить локально» only when there is something local to answer with.
        if a == ErrorAction::AnswerLocally && !local_ready {
            continue;
        }
        let (label, g) = action_title(a);
        let ac = actions.clone();
        acts.push(chat_button(p, g, label, i == 0, BTN, move || match a {
            ErrorAction::Retry => (ac.on_retry)(msg),
            ErrorAction::AnswerLocally => (ac.on_answer_locally)(msg),
            other => (ac.on_error_action)(msg, other),
        }));
    }
    let detail_text = details.map(str::to_string).or_else(|| match e {
        AgentError::Internal(_) | AgentError::LoadFailed(_) | AgentError::ModelNotDownloaded(_) | AgentError::CloudRequest(..) => Some(e.to_string()),
        _ => None,
    });
    if detail_text.is_some() {
        let tg = toggle.clone();
        acts.push(
            Button::new(
                move || tg(msg, UiToggle::Details),
                HStack::new(views![
                    Text::verbatim(t(Key::ChatErrorDetails)).font(sage_font(12.0, FontWeight::Medium)).foreground(p.tx2),
                    glyph(Glyph::Chev, 10.0, p.tx3).rotation_effect(Angle::degrees(if details_open { 90.0 } else { 0.0 })),
                ])
                .spacing(6.0)
                .padding_edges(Edges::HORIZONTAL, BTN.1)
                .frame(FrameSpec::new().height(BTN.0))
                .content_shape(Rectangle::new()),
            )
            .button_style(ButtonStyle::Plain),
        );
    }
    let card = VStack::new(views![
        VStack::new(views![
            Text::verbatim(title).font(sage_font(13.0, FontWeight::Medium)).foreground(p.error),
            body.map(|b| Text::verbatim(b).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx2).padding_edges(Edges::TOP, 2.0)),
        ])
        .alignment(HAlign::Leading)
        .spacing(0.0),
        (!acts.is_empty()).then(|| HStack::new(acts).spacing(8.0)),
        (details_open).then(|| detail_text.clone().map(|d| Text::verbatim(d).font(Font::system_mono(11.5, FontWeight::Regular)).foreground(p.tx3).text_selection(true))).flatten(),
    ])
    .alignment(HAlign::Leading)
    .spacing(10.0)
    // `.errc`: border 1px + padding 12.
    .padding(13.0)
    .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
    .background(RoundedRectangle::new(12.0).fill(p.error.opacity(0.08)))
    .overlay(RoundedRectangle::new(12.0).stroke_border(p.error.opacity(0.28), 1.0));
    Some(card)
}

// ---------------------------------------------------------------------------------- message header

/// `4,2 с` / `4.2 s`.
pub fn seconds_label(ms: u64) -> String {
    let s = format!("{:.1}", ms as f64 / 1000.0);
    let s = if language() == AppLanguage::Ru { s.replace('.', ",") } else { s };
    fill(t(Key::ChatAnswerSeconds), &[("s", &s)])
}

/// Engine part of the header: «DeepSeek · deepseek-flash · 4,2 с», «отвечает · На Mac» while running,
/// «… · локально вместо GLM» after «Ответить локально».
pub fn header_engine_text(msg: &Message, running: bool, fallback_engine: &str) -> String {
    let engine = msg.engine.as_ref().map(|e| e.display.clone()).unwrap_or_else(|| fallback_engine.to_string());
    if running {
        return fill(t(Key::ChatAnswering), &[("engine", &engine)]);
    }
    let mut parts = vec![engine];
    if let Some(i) = &msg.instead_of {
        parts.push(fill(t(Key::ChatAnswerInsteadOf), &[("engine", i.engine.display_name())]));
    }
    if let Some(s) = msg.stats.filter(|s| s.total_ms > 0) {
        parts.push(seconds_label(s.total_ms));
    }
    parts.retain(|s| !s.is_empty());
    parts.join(" · ")
}

/// ✦ avatar (1.1.0: 27 pt, `acs`, radius `xs`) — or the 1.1.0 «!» error avatar.
pub fn avatar(p: &ThemePalette, error: bool) -> View {
    if error {
        Text::verbatim("!").font(sage_font(13.0, FontWeight::Bold)).foreground(p.error).frame(FrameSpec::fixed(27.0, 27.0)).background(RoundedRectangle::new(Radius::XS).fill(p.error.opacity(0.14)))
    } else {
        spark_mark(14.0, p.ac).frame(FrameSpec::fixed(27.0, 27.0)).background(RoundedRectangle::new(Radius::XS).fill(p.acs))
    }
}

/// `MessageHeader` (mockup `.msg-h`): avatar, «Sage», engine text.
pub fn message_header(p: &ThemePalette, engine_text: &str, error: bool) -> View {
    HStack::new(views![
        avatar(p, error),
        Text::verbatim("Sage").font(sage_font(13.0, FontWeight::Semibold)).foreground(p.tx),
        Text::verbatim(engine_text).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1))
            .transition(Transition::opacity_from(0.72).insertion_only()).id(engine_text),
    ])
    .alignment(VAlign::Center)
    .spacing(10.0)
    .frame(FrameSpec::new().height(27.0))
}

// ---------------------------------------------------------------------------------- answer actions

fn foot_item(p: &ThemePalette, g: Glyph, title: Option<&str>) -> View {
    HStack::new(views![glyph(g, 13.0, p.tx2), title.map(|s| Text::verbatim(s).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx2))])
        .spacing(4.0)
        .padding_edges(Edges::HORIZONTAL, 6.0)
        .frame(FrameSpec::new().height(24.0))
        .hover_highlight(p.bgh, 6.0)
        .content_shape(Rectangle::new())
}

/// Copy as Markdown, ⌥ = plain text.
pub fn copy_answer(markdown: &str, plain: bool) {
    let s = if plain { sage_core::markdown::plain_text(markdown) } else { markdown.to_string() };
    copy_to_clipboard(&s);
}

type Choice = (String, Rc<dyn Fn()>);

/// Regenerate choices: «Ответить заново» + «Ответить через …» for each engine.
fn regenerate_choices(msg: MessageId, actions: &Rc<ChatActions>) -> Vec<Choice> {
    let a = actions.clone();
    let mut v: Vec<Choice> = vec![(t(Key::ChatAnswerRegenerate).to_string(), Rc::new(move || (a.on_regenerate)(msg, None)))];
    for e in AiEngine::ALL {
        let a = actions.clone();
        v.push((fill(t(Key::ChatAnswerRegenerateWith), &[("engine", e.display_name())]), Rc::new(move || (a.on_regenerate)(msg, Some(e)))));
    }
    v
}

/// «В заметку» choices: at the editor caret, at the end, as a new note.
fn insert_choices(msg: MessageId, actions: &Rc<ChatActions>) -> Vec<Choice> {
    [(Key::ChatAnswerInsertAtCursor, InsertMode::AtCursor), (Key::ChatAnswerInsertAppend, InsertMode::Append), (Key::ChatAnswerInsertNewNote, InsertMode::NewNote)]
        .into_iter()
        .map(|(k, m)| {
            let a = actions.clone();
            (t(k).to_string(), Rc::new(move || (a.on_insert)(msg, m)) as Rc<dyn Fn()>)
        })
        .collect()
}

fn menu_items(choices: Vec<Choice>, separator_after_first: bool) -> Vec<MenuItem> {
    let mut v = Vec::with_capacity(choices.len() + 1);
    for (i, (title, f)) in choices.into_iter().enumerate() {
        v.push(MenuItem::action(&title, move || f()));
        if i == 0 && separator_after_first {
            v.push(MenuItem::separator());
        }
    }
    v
}

/// Regenerate menu items: «Ответить заново», separator, «Ответить через …» for each engine.
pub fn regenerate_items(msg: MessageId, actions: &Rc<ChatActions>) -> Vec<MenuItem> {
    menu_items(regenerate_choices(msg, actions), true)
}

pub fn insert_items(msg: MessageId, actions: &Rc<ChatActions>) -> Vec<MenuItem> {
    menu_items(insert_choices(msg, actions), false)
}

/// The choices of a hover-mounted menu as accessibility custom actions of `v` (VoiceOver «Actions»).
fn with_ax_actions(v: View, choices: Vec<Choice>) -> View {
    choices.into_iter().fold(v, |v, (title, f)| v.accessibility_action(&title, move || f()))
}

/// Native menu trigger (invisible, `title` for accessibility) over a face drawn from the mockup.
fn menu_over(face: View, title: &str, items: impl Fn() -> Vec<MenuItem> + 'static) -> View {
    face.overlay(Menu::new(MenuLabel::text(title).color(Color::CLEAR), items).menu_style(MenuStyle::BorderlessButton).menu_indicator(false).fill())
}

/// `AnswerActions` (mockup `.afoot`): ⧉ · ↻ ▾ · ⤓ В заметку ▾ · | ↶ Отменить изменения ответа · commit.
/// Every icon is a mockup glyph in palette colours (follows a dark/light switch with the row). The
/// two menus' native triggers are mounted while the pointer is over the row: an answer that
/// finishes (trace fold) or scrolls into view creates no `NSPopUpButton`s. Until then VoiceOver
/// reaches every menu item as a custom action — «Ответить через …» on the ↻ button, the «В заметку»
/// items on its label — which costs no native view.
pub fn answer_actions(p: &ThemePalette, msg: &Message, git_on: bool, actions: &Rc<ChatActions>) -> View {
    let p = *p;
    let id = msg.id;
    let md: Rc<str> = Rc::from(msg.text.as_str());
    let a = actions.clone();
    let copy = Button::new(
        move || {
            let plain = kit_ui::events::current_modifiers().contains(Modifiers::OPTION);
            copy_answer(&md, plain);
            (a.on_copy)(id, plain);
        },
        foot_item(&p, Glyph::Copy, None),
    )
    .button_style(ButtonStyle::Plain)
    .help(t(Key::ChatAnswerCopyHint));
    // ↻ regenerates; its ▾ opens «Ответить заново / через …» (one `.a` item in the mockup).
    let a2 = actions.clone();
    let regen = with_ax_actions(
        Button::new(
            move || (a2.on_regenerate)(id, None),
            glyph(Glyph::Refresh, 13.0, p.tx2).padding_insets(EdgeInsets { top: 0.0, leading: 6.0, bottom: 0.0, trailing: 2.0 }).frame(FrameSpec::new().height(24.0)).content_shape(Rectangle::new()),
        )
        .button_style(ButtonStyle::Plain)
        .help(t(Key::ChatAnswerRegenerate)),
        regenerate_choices(id, actions).split_off(1),
    );
    let regen_face = glyph(Glyph::ChevDown, 10.0, p.tx3).padding_insets(EdgeInsets { top: 0.0, leading: 2.0, bottom: 0.0, trailing: 6.0 }).frame(FrameSpec::new().height(24.0));
    let insert_face = HStack::new(views![
        glyph(Glyph::Insert, 13.0, p.tx2),
        Text::verbatim(t(Key::ChatAnswerInsert)).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx2),
        glyph(Glyph::ChevDown, 10.0, p.tx3),
    ])
    .spacing(4.0)
    .padding_edges(Edges::HORIZONTAL, 6.0)
    .frame(FrameSpec::new().height(24.0))
    .into_view();
    let insert_ax = with_ax_actions(insert_face.clone(), insert_choices(id, actions));
    let undo_turn = (msg.applied_changes().next().is_some() && msg.turn.is_some()).then(|| {
        let a5 = actions.clone();
        Button::new(move || (a5.on_undo_turn)(id), foot_item(&p, Glyph::Undo, Some(t(Key::ChatAnswerUndoAll)))).button_style(ButtonStyle::Plain).into_view()
    });
    let commit = (git_on).then(|| msg.commit.clone()).flatten().map(|h| {
        HStack::new(views![glyph(Glyph::Commit, 13.0, p.tx3), Text::verbatim(fill(t(Key::ChatAnswerCommit), &[("hash", &h)])).font(Font::system_mono(11.0, FontWeight::Regular)).foreground(p.tx3)])
            .spacing(4.0)
            .padding_edges(Edges::HORIZONTAL, 6.0)
            .into_view()
    });
    let actions = actions.clone();
    stateful(move |scope| {
        let armed = scope.state(|| false);
        let arm = armed.clone();
        let (a3, a4) = (actions.clone(), actions.clone());
        let (regen_more, insert) = if armed.get() {
            (
                menu_over(regen_face.clone(), t(Key::ChatAnswerRegenerate), move || regenerate_items(id, &a3)),
                // The native pop-up speaks for itself now; the face's actions would duplicate it.
                menu_over(insert_face.clone().accessibility_hidden(true), t(Key::ChatAnswerInsert), move || insert_items(id, &a4)),
            )
        } else {
            (regen_face.clone(), insert_ax.clone())
        };
        let regen = HStack::new(views![regen.clone(), regen_more]).spacing(0.0).hover_highlight(p.bgh, 6.0);
        let insert = insert.hover_highlight(p.bgh, 6.0);
        let sep = || Rectangle::new().fill(p.bd).frame(FrameSpec::fixed(1.0, 14.0)).padding_edges(Edges::HORIZONTAL, 6.0);
        HStack::new(views![copy.clone(), regen, insert, undo_turn.is_some().then(sep), undo_turn.clone(), commit.is_some().then(sep), commit.clone()])
            .alignment(VAlign::Center)
            .spacing(2.0)
            .on_hover(move |h| {
                if h {
                    arm.set(true);
                }
            })
            .into_view()
    })
}

// --------------------------------------------------------------------------- strip, bubble, empty

/// Compaction marker «📌 Сжато N сообщений» (mockup `.summary`); click toggles the summary text.
pub fn summary_strip(p: &ThemePalette, compacted: u32, text: &str, open: bool, on_toggle: Rc<dyn Fn()>) -> View {
    let line = || Rectangle::new().fill(p.bd).height(1.0).max_width_infinity();
    let label = Button::new(
        move || on_toggle(),
        HStack::new(views![glyph(Glyph::Pin, 12.0, p.tx3), Text::verbatim(plural(Key::ChatSummaryCompacted, compacted as i64)).font(sage_font(12.0, FontWeight::Regular)).foreground(p.tx3), glyph(Glyph::Chev, 10.0, p.tx3).rotation_effect(Angle::degrees(if open { 90.0 } else { 0.0 }))]).spacing(6.0).content_shape(Rectangle::new()),
    )
    .button_style(ButtonStyle::Plain);
    VStack::new(views![
        HStack::new(views![line(), label, line()]).alignment(VAlign::Center).spacing(10.0),
        open.then(|| Text::verbatim(text).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx2).line_spacing(4.0).text_selection(true).padding_edges(Edges::HORIZONTAL, 37.0)),
    ])
    .spacing(8.0)
    .into_view()
}

/// 1.1.0 user-bubble shape: radii 14 except the bottom-trailing 4.
fn bubble_shape() -> Path {
    Path::custom(|r: Rect| {
        let (x0, y0, x1, y1) = (r.min_x(), r.min_y(), r.max_x(), r.max_y());
        let (tl, tr, br, bl) = (14.0f64.min(r.height() / 2.0), 14.0f64.min(r.height() / 2.0), 4.0, 14.0f64.min(r.height() / 2.0));
        let k = 0.5523;
        let mut d = PathData::new();
        d.move_to(x0 + tl, y0);
        d.line_to(x1 - tr, y0);
        d.cubic_to(x1, y0 + tr, Point::new(x1 - tr + tr * k, y0), Point::new(x1, y0 + tr - tr * k));
        d.line_to(x1, y1 - br);
        d.cubic_to(x1 - br, y1, Point::new(x1, y1 - br + br * k), Point::new(x1 - br + br * k, y1));
        d.line_to(x0 + bl, y1);
        d.cubic_to(x0, y1 - bl, Point::new(x0 + bl - bl * k, y1), Point::new(x0, y1 - bl + bl * k));
        d.line_to(x0, y0 + tl);
        d.cubic_to(x0 + tl, y0, Point::new(x0, y0 + tl - tl * k), Point::new(x0 + tl - tl * k, y0));
        d.close();
        d
    })
}

/// User message: 1.1.0 accent bubble (max 480, `Spacer(minLength: 40)`), hover ✎ / ⧉ on its left.
pub fn user_bubble(p: &ThemePalette, msg: &Message, actions: &Rc<ChatActions>) -> View {
    let p = *p;
    let id = msg.id;
    let text = msg.text.clone();
    let actions = actions.clone();
    stateful(move |scope| {
        let hover = scope.state(|| false);
        let h = hover.clone();
        let (a1, a2, t2) = (actions.clone(), actions.clone(), text.clone());
        let tools = HStack::new(views![
            Button::new(move || (a1.on_edit)(id), glyph(Glyph::Pencil, 14.0, p.tx3).padding(5.0).hover_highlight(p.bgh, 6.0).content_shape(Rectangle::new())).button_style(ButtonStyle::Plain).help(t(Key::ChatUserEdit)),
            Button::new(
                move || {
                    copy_to_clipboard(&t2);
                    (a2.on_copy)(id, false)
                },
                glyph(Glyph::Copy, 14.0, p.tx3).padding(5.0).hover_highlight(p.bgh, 6.0).content_shape(Rectangle::new()),
            )
            .button_style(ButtonStyle::Plain)
            .help(t(Key::ChatCopy)),
        ])
        .spacing(2.0)
        .padding_edges(Edges::BOTTOM, 4.0)
        .opacity(if hover.get() { 1.0 } else { 0.0 })
        .allows_hit_testing(hover.get());
        HStack::new(views![
            Spacer::min_length(40.0),
            tools,
            Text::verbatim(text.clone())
                .sage_type(SageTextStyle::Ui)
                .foreground(p.on_accent)
                .text_selection(true)
                .padding_edges(Edges::VERTICAL, 11.0)
                .padding_edges(Edges::HORIZONTAL, 15.0)
                .background(bubble_shape().fill(p.ac))
                .frame(FrameSpec::new().max_width(480.0).alignment(Alignment::TRAILING)),
        ])
        .alignment(VAlign::Bottom)
        .spacing(6.0)
        .on_hover(move |v| h.set(v))
    })
}

/// 1.1.0 «thinking» row: avatar + typing dots in a `bg2` card.
pub fn typing_row(p: &ThemePalette) -> View {
    HStack::new(views![
        avatar(p, false),
        typing_dots(None).padding_edges(Edges::VERTICAL, 13.0).padding_edges(Edges::HORIZONTAL, 16.0).background(RoundedRectangle::new(13.0).fill(p.bg2)).overlay(RoundedRectangle::new(13.0).stroke_border(p.bd, 1.0)),
        Spacer::min_length(40.0),
    ])
    .spacing(11.0)
    .into_view()
}

/// Empty-state `askBody` for the selected engine (draft copy, specs/06 §2).
pub fn ask_body(engine: AiEngine) -> String {
    match engine {
        AiEngine::Local => t(Key::ChatAskBodyLocal).to_string(),
        cloud => fill(t(Key::ChatAskBodyCloud), &[("engine", cloud.display_name())]),
    }
}

/// Suggestion chips: the first depends on the scope, then 1.1.0's «Выдели главное», «Задай вопросы».
pub fn suggestions(scope: ScopeKind) -> [(&'static str, String); 3] {
    let first = match scope {
        ScopeKind::Folder => t(Key::ChatSuggestFolder),
        ScopeKind::Note => t(Key::ChatSuggestNote),
        ScopeKind::Vault => t(Key::ChatSuggestVault),
    };
    [("✦", first.to_string()), ("🔑", t(Key::ChatSuggest2).to_string()), ("❓", t(Key::ChatSuggest3).to_string())]
}

fn suggestion_chip(p: &ThemePalette, icon: &'static str, text: String, on: Rc<dyn Fn(String)>) -> View {
    let p = *p;
    stateful(move |scope| {
        let hover = scope.state(|| false);
        let h = hover.clone();
        let (on, t2) = (on.clone(), text.clone());
        Button::new(
            move || on(t2.clone()),
            HStack::new(views![
                // Shape the complete emoji before centering it in the icon slot.
                Text::verbatim(icon).font(Font::system(13.0, FontWeight::Regular)).foreground(p.tx2).fixed_size().frame(FrameSpec::new().width(18.0)),
                Text::verbatim(text.clone()).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx2),
                Spacer::min_length(0.0),
            ])
            .spacing(9.0)
            .padding_edges(Edges::VERTICAL, 11.0)
            .padding_edges(Edges::HORIZONTAL, 14.0)
            .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
            .background(RoundedRectangle::new(Radius::MD).fill(if hover.get() { p.bgh } else { p.bg1 }))
            .overlay(RoundedRectangle::new(Radius::MD).stroke_border(if hover.get() { p.bd2 } else { p.bd }, 1.0)),
        )
        .button_style(ButtonStyle::Plain)
        .on_hover(move |v| h.set(v))
    })
}

/// 1.1.0 empty state (✦ tile 52, `askTitle` 19 bold, `askBody` 13 tx2 ≤ 300, 3 chips ≤ 300).
pub fn empty_state(p: &ThemePalette, engine: AiEngine, scope: ScopeKind, on_suggestion: Rc<dyn Fn(String)>) -> View {
    let chips: Vec<View> = suggestions(scope).into_iter().map(|(i, s)| suggestion_chip(p, i, s, on_suggestion.clone())).collect();
    VStack::new(views![
        Spacer::new(),
        spark_mark(26.0, p.ac).frame(FrameSpec::fixed(52.0, 52.0)).background(RoundedRectangle::new(14.0).fill(p.acs)),
        Text::verbatim(t(Key::ChatAskTitle)).font(sage_font(19.0, FontWeight::Bold)).foreground(p.tx).padding_edges(Edges::TOP, 18.0),
        Text::verbatim(ask_body(engine)).font(sage_font(13.0, FontWeight::Regular)).foreground(p.tx2).multiline_text_alignment(TextAlignment::Center).line_spacing(2.0).frame(FrameSpec::new().max_width(300.0)).padding_edges(Edges::TOP, 7.0),
        VStack::new(chips).spacing(9.0).frame(FrameSpec::new().max_width(300.0)).padding_edges(Edges::TOP, 22.0),
        Spacer::new(),
    ])
    .spacing(0.0)
    .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
    .padding_edges(Edges::HORIZONTAL, 30.0)
}

/// Quiet «Остановлено» after a stopped answer.
pub fn stopped_line(p: &ThemePalette) -> View {
    Text::verbatim(t(Key::ChatAnswerStopped)).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx3).into_view()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dl(kind: DiffKind, s: &str) -> DiffLine {
        DiffLine { kind, text: s.into() }
    }

    #[test]
    fn diff_numbers_follow_hunks() {
        let lines = vec![dl(DiffKind::Hunk, "@@ -41,3 +41,5 @@"), dl(DiffKind::Context, "## Итоги"), dl(DiffKind::Removed, "Ноябрь: TBD"), dl(DiffKind::Added, "Ноябрь: 1 240 000 ₽"), dl(DiffKind::Added, "- [ ] x")];
        assert_eq!(numbered(&lines), vec![None, Some(41), Some(42), Some(42), Some(43)]);
        let m = pair_marks(&lines);
        assert_eq!(m[2], Some(("Ноябрь: ".len(), "Ноябрь: TBD".len())));
        assert_eq!(m[3], Some(("Ноябрь: ".len(), "Ноябрь: 1 240 000 ₽".len())));
        assert_eq!(m[4], None);
    }

    #[test]
    fn error_texts_per_kind() {
        sage_core::localization::set_language(AppLanguage::Ru);
        let (title, body) = error_texts(&AgentError::CloudTimeout(kit_cloud::CloudProvider::Glm), true).unwrap();
        assert!(title.contains("GLM"), "{title}");
        assert!(body.is_some());
        assert!(error_texts(&AgentError::Cancelled, true).is_none());
        // A server error never reads as «no network».
        let (title, body) = error_texts(&AgentError::CloudServer(kit_cloud::CloudProvider::DeepSeek), true).unwrap();
        assert_eq!(title, "DeepSeek не отвечает — ошибка на стороне сервера");
        assert_eq!(body, None);
    }

    #[test]
    fn seconds_format_by_language() {
        sage_core::localization::set_language(AppLanguage::Ru);
        assert_eq!(seconds_label(4200), "4,2 с");
        sage_core::localization::set_language(AppLanguage::En);
        assert_eq!(seconds_label(4200), "4.2 s");
        sage_core::localization::set_language(AppLanguage::Ru);
    }
}

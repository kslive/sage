//! «Ход работы» (specs/06 §4–§5, concept B): every agent activity of one answer is a node on one
//! vertical trace line under ✦ — tool steps (consecutive reads folded into «Прочитал N заметок»),
//! reasoning «Думаю…» → «Думал N с», changes (✎ + `FileChangeCard`), pending confirmations (● red,
//! click → the `ConfirmDock`), failed steps (⚠, not fatal) and the model's narration between steps.
//! Labels are present tense while running (the tool layer's chip text) and past tense when done.
//!
//! Folding: while the answer runs the trace is open; when the turn ends it collapses into one row
//! «N шагов ▸» — unless a confirmation is pending, a change is unreviewed (neither «Принять» nor
//! «Отменить») or a step failed. The user's own expand/collapse (per message, kept in the
//! `MessageList`, so it survives virtualization) always wins over the automatic state.

use std::collections::HashMap;
use std::rc::Rc;

use kit_ui::prelude::*;
use sage_ai::{ChangeState, ConfirmState, Message, MessageId, Part, StepStatus};
use sage_core::localization::{Key, fill, plural, t};
use sage_design::prelude::*;
use sage_tools::{ChangeOp, ConfirmReason};
use serde_json::Value;

use super::blocks::css_leading;
use super::cards::file_change_card;
use super::transcript::{ChatActions, OpenTarget};

/// Mockup `.reason-b` line height (`line-height: 1.55`).
pub const REASONING_LINE_HEIGHT: f64 = 1.55;
/// Mockup body line height (`line-height: 1.45`): result rows of an expanded step.
const BODY_LINE_HEIGHT: f64 = 1.45;

// ------------------------------------------------------------------------------------------ glyphs

/// Line icons of the chat mockup (`mockups/chat/shell.js` symbols, exact paths).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Glyph {
    Spark,
    Folder,
    File,
    Chev,
    ChevDown,
    Copy,
    Trash,
    Check,
    Search,
    Pencil,
    Refresh,
    Undo,
    Insert,
    Tag,
    Bulb,
    Commit,
    Warn,
    Pin,
    Link,
    Down,
}

impl Glyph {
    fn path(self) -> (&'static str, f64, f64, bool) {
        // (d, viewBox, stroke width, filled)
        match self {
            Glyph::Spark => (
                "M12 2c.2 4 1.1 6 3.1 7.1c1.4.8 3.1 1.2 5.9 1.9c-2.8.7-4.5 1.1-5.9 1.9C13.1 14 12.2 16 12 20c-.2-4-1.1-6-3.1-7.1c-1.4-.8-3.1-1.2-5.9-1.9c2.8-.7 4.5-1.1 5.9-1.9C10.9 8 11.8 6 12 2Z",
                24.0,
                0.0,
                true,
            ),
            Glyph::Folder => (
                "M2.5 6a1.5 1.5 0 0 1 1.5 -1.5h2.6c.43 0 .84 .18 1.13 .5l.74 .8a1.5 1.5 0 0 0 1.1 .48H16A1.5 1.5 0 0 1 17.5 7.8V14A1.5 1.5 0 0 1 16 15.5H4A1.5 1.5 0 0 1 2.5 14V6z",
                20.0,
                1.4,
                false,
            ),
            Glyph::File => ("M5 2.75h5.1L15.25 7.9V16A1.25 1.25 0 0 1 14 17.25H5A1.25 1.25 0 0 1 3.75 16V4A1.25 1.25 0 0 1 5 2.75z M9.9 3v4.4h4.4", 20.0, 1.4, false),
            Glyph::Chev => ("M6 4l4 4-4 4", 16.0, 1.6, false),
            Glyph::ChevDown => ("M4 6l4 4 4-4", 16.0, 1.6, false),
            Glyph::Copy => (
                "M7.1 5.5h4.8a1.6 1.6 0 0 1 1.6 1.6v4.8a1.6 1.6 0 0 1 -1.6 1.6H7.1a1.6 1.6 0 0 1 -1.6 -1.6V7.1a1.6 1.6 0 0 1 1.6 -1.6z M3.5 10.5H3A1.5 1.5 0 0 1 1.5 9V3A1.5 1.5 0 0 1 3 1.5h6A1.5 1.5 0 0 1 10.5 3v.5",
                16.0,
                1.4,
                false,
            ),
            Glyph::Trash => ("M3.5 5h9M6.5 5V3.5h3V5M5 5l.5 8h5l.5-8", 16.0, 1.4, false),
            Glyph::Check => ("M3 8.5l3.2 3L13 4.5", 16.0, 1.4, false),
            Glyph::Search => ("M7 2.5a4.5 4.5 0 1 0 0 9a4.5 4.5 0 1 0 0-9zM10.3 10.3l3.2 3.2", 16.0, 1.4, false),
            Glyph::Pencil => ("M10.2 3.3l2.5 2.5-7.2 7.2H3v-2.5z", 16.0, 1.4, false),
            Glyph::Refresh => ("M13 8a5 5 0 1 1-1.46-3.54M13 2.5v3h-3", 16.0, 1.4, false),
            Glyph::Undo => ("M5.5 3.5L2.5 6.5l3 3M2.5 6.5h7a3.5 3.5 0 0 1 0 7H7", 16.0, 1.4, false),
            Glyph::Insert => ("M8 2.5v7M5 6.5l3 3 3-3M2.5 10.5v1.5a1.5 1.5 0 0 0 1.5 1.5h8a1.5 1.5 0 0 0 1.5-1.5v-1.5", 16.0, 1.4, false),
            Glyph::Tag => ("M2.5 3.5v3.9l6.1 6.1 4.9-4.9-6.1-6.1H3.5a1 1 0 0 0-1 1zM5.6 5.6h.01", 16.0, 1.5, false),
            Glyph::Bulb => ("M6 12h4M6.6 14h2.8M8 2a4 4 0 0 0-2.3 7.3c.4.3.8.8.8 1.3v.4h3v-.4c0-.5.4-1 .8-1.3A4 4 0 0 0 8 2z", 16.0, 1.4, false),
            Glyph::Commit => ("M1.5 8h4M10.5 8h4M5.5 8a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0", 16.0, 1.4, false),
            Glyph::Warn => ("M8 2.3l6.2 10.9H1.8zM8 6.5v3M8 11.4v.01", 16.0, 1.4, false),
            Glyph::Pin => ("M5.5 2.5h5M6.6 2.5v3.8L4.3 9h7.4L9.4 6.3V2.5M8 9v4.5", 16.0, 1.4, false),
            Glyph::Link => ("M6.5 9.5l3-3M7 4.5l1-1a2.8 2.8 0 0 1 4 4l-1 1M9 11.5l-1 1a2.8 2.8 0 0 1-4-4l1-1", 16.0, 1.4, false),
            Glyph::Down => ("M8 3v9.5M4 8.5l4 4 4-4", 16.0, 1.4, false),
        }
    }
}

/// A chat glyph at `size` in `color` (round caps/joins, stroke scaled with the size).
pub fn glyph(g: Glyph, size: f64, color: Color) -> View {
    let (d, vb, w, filled) = g.path();
    let shape = svg_shape(d, Size::new(vb, vb));
    let v = if filled {
        shape.fill(color)
    } else {
        shape.stroke(color, StrokeStyle { line_width: w * size / vb, line_cap: LineCap::Round, line_join: LineJoin::Round, ..StrokeStyle::width(1.0) })
    };
    v.frame(FrameSpec::fixed(size, size))
}

/// The glyph as an inline `Text` image of `size` pt (same path and stroke as [`glyph`]), drawn in
/// the span's colour.
pub fn glyph_attachment(g: Glyph, size: f64) -> TextAttachment {
    let (d, vb, w, filled) = g.path();
    let path = SvgPath::parse(d).fitted(Size::new(vb, vb), Rect::new(0.0, 0.0, size, size));
    TextAttachment::path(path, Size::new(size, size), (!filled).then_some(w * size / vb))
}

// ------------------------------------------------------------------------------------------- model

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeStatus {
    Ok,
    Running,
    Error,
    Edit,
    Pending,
    /// Reasoning, undone changes, cancelled confirmations.
    Dim,
    /// The model's narration between steps (no icon, small dot).
    Note,
}

/// One row of an expanded step (clickable when `path` is set).
#[derive(Clone, Debug, PartialEq)]
pub struct ResultRow {
    pub path: Option<String>,
    pub title: String,
    pub secondary: Option<String>,
    pub folder: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NodeBody {
    None,
    Reasoning(String),
    Rows { rows: Vec<ResultRow>, more: usize },
    /// First lines of a read note.
    Lines(String),
    Error(String),
    /// Index of the `Part::Change`.
    Change(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TraceNode {
    /// Stable within the message: index of the node's first part.
    pub key: u64,
    pub status: NodeStatus,
    pub glyph: Glyph,
    pub label: String,
    pub summary: Option<String>,
    pub body: NodeBody,
    pub default_open: bool,
    /// Pending confirmation id (click → ConfirmDock).
    pub confirm: Option<String>,
}

impl TraceNode {
    pub fn expandable(&self) -> bool {
        !matches!(self.body, NodeBody::None)
    }
}

/// An assistant message split for concept B: compaction marker, trace nodes, answer text, error.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageLayout {
    pub summary: Option<(u32, String)>,
    pub nodes: Vec<TraceNode>,
    /// `Part::Text` indices of the answer (after the last trace node).
    pub answer: Vec<usize>,
    /// `Part::Error` index (not `Cancelled`).
    pub error: Option<usize>,
    /// The turn was stopped by the user («Остановлено»).
    pub stopped: bool,
}

impl MessageLayout {
    /// A pending confirmation, an unreviewed change or a failed step keep the trace open.
    pub fn keeps_open(&self) -> bool {
        self.nodes.iter().any(|n| matches!(n.status, NodeStatus::Pending | NodeStatus::Error))
            || self.nodes.iter().any(|n| n.status == NodeStatus::Edit && n.default_open)
    }

    /// Automatic fold at turn end («N шагов ▸»).
    pub fn auto_folded(&self, running: bool) -> bool {
        !running && self.nodes.iter().any(|n| n.status != NodeStatus::Note) && !self.keeps_open()
    }

    /// The folded row: «N шагов» + the first labels as a summary.
    pub fn fold_row(&self) -> (String, String) {
        let steps: Vec<&TraceNode> = self.nodes.iter().filter(|n| n.status != NodeStatus::Note).collect();
        let summary = steps
            .iter()
            .take(3)
            .map(|n| {
                let mut c = n.label.chars();
                match c.next() {
                    Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        (plural(Key::ChatStepGroupDone, steps.len() as i64), summary)
    }
}

fn arg<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| match &args[*k] {
        Value::String(s) if !s.is_empty() => Some(s.as_str()),
        Value::Array(a) => a.first().and_then(Value::as_str),
        _ => None,
    })
}

fn leaf(p: &str) -> String {
    let l = p.trim_end_matches('/').rsplit('/').next().unwrap_or(p);
    l.strip_suffix(".md").unwrap_or(l).to_string()
}

fn trim_ellipsis(s: &str) -> &str {
    s.trim_end_matches('…').trim_end_matches("...").trim_end()
}

/// Read/inspect tools (no change, no confirmation).
fn is_read_tool(tool: &str) -> bool {
    matches!(
        tool,
        "get_context" | "list" | "tree" | "read" | "search" | "find_by_date" | "links" | "tags" | "notes_with_tag" | "frontmatter" | "git_log" | "git_diff" | "git_show"
    )
}

fn folder_label(path: Option<&str>) -> String {
    match path.map(|p| p.trim_end_matches('/')) {
        None | Some("") | Some(".") | Some("/") => t(Key::ChatCtxVault).to_string(),
        Some(p) => p.to_string(),
    }
}

/// Past-tense label of a finished read step.
pub fn done_label(tool: &str, args: &Value, result: Option<&Value>, chip_text: &str) -> String {
    let res = result.cloned().unwrap_or(Value::Null);
    let title = || res["title"].as_str().map(str::to_string).or_else(|| arg(args, &["path", "note"]).map(leaf)).unwrap_or_default();
    match tool {
        "list" | "tree" => fill(t(Key::ChatStepListed), &[("path", &folder_label(res["path"].as_str().or_else(|| arg(args, &["path", "folder"]))))]),
        "read" => fill(t(Key::ChatStepRead), &[("title", &title())]),
        "search" => fill(t(Key::ChatStepSearched), &[("query", arg(args, &["query", "q", "text"]).unwrap_or_default())]),
        "find_by_date" => fill(t(Key::ChatStepFoundByDate), &[("date", arg(args, &["date", "from", "period"]).unwrap_or_default())]),
        "links" => fill(t(Key::ChatStepLinks), &[("title", &title())]),
        "tags" => t(Key::ChatStepTags).to_string(),
        "notes_with_tag" => fill(t(Key::ChatStepTagged), &[("tag", arg(args, &["tag"]).unwrap_or_default().trim_start_matches('#'))]),
        "frontmatter" => fill(t(Key::ChatStepProperties), &[("title", &title())]),
        "git_log" | "git_diff" | "git_show" => match arg(args, &["path", "note"]) {
            Some(p) => fill(t(Key::ChatStepHistoryOf), &[("title", &leaf(p))]),
            None => t(Key::ChatStepHistory).to_string(),
        },
        _ => trim_ellipsis(chip_text).to_string(),
    }
}

fn step_glyph(tool: &str) -> Glyph {
    match tool {
        "list" | "tree" => Glyph::Folder,
        "read" | "frontmatter" => Glyph::File,
        "search" | "find_by_date" => Glyph::Search,
        "tags" | "notes_with_tag" => Glyph::Tag,
        "links" => Glyph::Link,
        "git_log" | "git_diff" | "git_show" => Glyph::Commit,
        "delete" => Glyph::Trash,
        _ => Glyph::Pencil,
    }
}

const MAX_ROWS: usize = 12;

fn rows_of(tool: &str, result: &Value) -> Option<(Vec<ResultRow>, usize)> {
    let note_row = |v: &Value| -> Option<ResultRow> {
        let path = v["path"].as_str()?.to_string();
        let title = v["title"].as_str().map(str::to_string).unwrap_or_else(|| leaf(&path));
        let secondary = v["modified"].as_str().or_else(|| v["date"].as_str()).map(str::to_string);
        Some(ResultRow { path: Some(path), title, secondary, folder: false })
    };
    let mut rows: Vec<ResultRow> = match tool {
        "list" => result["entries"]
            .as_array()?
            .iter()
            .filter_map(|e| {
                if e["kind"].as_str() == Some("folder") {
                    let path = e["path"].as_str()?.to_string();
                    let n = e["note_count"].as_u64().unwrap_or(0) as i64;
                    Some(ResultRow { title: e["title"].as_str().map(str::to_string).unwrap_or_else(|| leaf(&path)), path: Some(path), secondary: Some(plural(Key::ChatStepNotes, n)), folder: true })
                } else {
                    note_row(e)
                }
            })
            .collect(),
        "search" | "find_by_date" => result["hits"].as_array()?.iter().filter_map(note_row).collect(),
        "notes_with_tag" => result["notes"]
            .as_array()?
            .iter()
            .filter_map(|p| p.as_str().map(|p| ResultRow { path: Some(p.to_string()), title: leaf(p), secondary: None, folder: false }))
            .collect(),
        "links" => ["outgoing", "incoming"]
            .iter()
            .flat_map(|k| result[*k].as_array().cloned().unwrap_or_default())
            .filter_map(|v| {
                let p = v.as_str().map(str::to_string).or_else(|| v["path"].as_str().map(str::to_string))?;
                Some(ResultRow { title: leaf(&p), path: Some(p), secondary: None, folder: false })
            })
            .collect(),
        "tags" => result["tags"]
            .as_array()?
            .iter()
            .filter_map(|v| Some(ResultRow { path: None, title: format!("#{}", v["tag"].as_str()?), secondary: v["notes"].as_u64().map(|n| plural(Key::ChatStepNotes, n as i64)), folder: false }))
            .collect(),
        "git_log" => result["commits"]
            .as_array()?
            .iter()
            .filter_map(|c| Some(ResultRow { path: None, title: c["subject"].as_str()?.to_string(), secondary: Some(format!("{} · {}", c["short_hash"].as_str().unwrap_or(""), c["date"].as_str().unwrap_or(""))), folder: false }))
            .collect(),
        _ => return None,
    };
    let total = rows.len()
        + ["entries_truncated", "hits_truncated", "notes_truncated", "tags_truncated", "commits_truncated"].iter().filter_map(|k| result[*k].as_u64()).sum::<u64>() as usize;
    let total = total.max(result["total"].as_u64().unwrap_or(0) as usize);
    let more = total.saturating_sub(rows.len().min(MAX_ROWS));
    rows.truncate(MAX_ROWS);
    if rows.is_empty() { None } else { Some((rows, more)) }
}

fn first_lines(s: &str, n: usize) -> String {
    s.lines().take(n).collect::<Vec<_>>().join("\n")
}

fn change_label(op: ChangeOp, title: &str, dest: &str, n: usize) -> String {
    match op {
        ChangeOp::Create => fill(t(Key::ChatStepCreated), &[("title", title)]),
        ChangeOp::CreateFolder => fill(t(Key::ChatStepCreatedFolder), &[("title", title)]),
        ChangeOp::Move => fill(t(Key::ChatStepMoved), &[("title", title), ("path", dest)]),
        ChangeOp::Rename => fill(t(Key::ChatStepRenamed), &[("title", title)]),
        ChangeOp::Delete => plural(Key::ChatStepDeleted, n as i64),
        ChangeOp::Edit | ChangeOp::Append | ChangeOp::Overwrite | ChangeOp::Frontmatter => fill(t(Key::ChatStepEdited), &[("title", title)]),
    }
}

/// Splits an assistant message into the concept-B layout.
pub fn layout(msg: &Message) -> MessageLayout {
    let parts = &msg.parts;
    let mut out = MessageLayout::default();
    // Call ids that produced a change / a confirmation (their step rows are represented by those nodes).
    let changed: HashMap<&str, usize> = parts
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p {
            Part::Change { change, .. } => Some((change.call_id.as_str(), i)),
            _ => None,
        })
        .collect();
    let confirmed: HashMap<&str, usize> = parts
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p {
            Part::Confirm { op, .. } => Some((op.call.id(), i)),
            _ => None,
        })
        .collect();
    // Last part that is a trace node: text after it is the answer.
    let is_node_part = |p: &Part| match p {
        Part::Step { chip, .. } => !chip.hidden,
        Part::Reasoning { .. } | Part::Change { .. } | Part::Confirm { .. } => true,
        _ => false,
    };
    let last_node = parts.iter().rposition(is_node_part);
    let mut i = 0;
    while i < parts.len() {
        match &parts[i] {
            Part::Summary { compacted, text } => out.summary = Some((*compacted, text.clone())),
            Part::Error { error, .. } => {
                if *error == sage_ai::AgentError::Cancelled {
                    out.stopped = true;
                } else {
                    out.error = Some(i);
                }
            }
            Part::Text { markdown } => {
                if last_node.is_some_and(|l| i < l) {
                    if !markdown.trim().is_empty() {
                        out.nodes.push(TraceNode {
                            key: i as u64,
                            status: NodeStatus::Note,
                            glyph: Glyph::Chev,
                            label: markdown.trim().to_string(),
                            summary: None,
                            body: NodeBody::None,
                            default_open: false,
                            confirm: None,
                        });
                    }
                } else {
                    out.answer.push(i);
                }
            }
            Part::Reasoning { text, seconds, done } => out.nodes.push(TraceNode {
                key: i as u64,
                status: NodeStatus::Dim,
                glyph: Glyph::Bulb,
                label: if *done { fill(t(Key::ChatReasoningThought), &[("s", &format!("{}", seconds.round().max(1.0) as u64))]) } else { t(Key::ChatReasoningThinking).to_string() },
                summary: None,
                body: NodeBody::Reasoning(text.clone()),
                default_open: false,
                confirm: None,
            }),
            Part::Step { call_id, tool, chip, status, summary, detail } => {
                if chip.hidden {
                    i += 1;
                    continue;
                }
                let args = detail.as_ref().map(|d| d.args.clone()).unwrap_or(Value::Null);
                let result = detail.as_ref().and_then(|d| d.result.clone());
                // A declined confirmation fails its call: the «Отменено» node stands for it.
                let declined = confirmed.get(call_id.as_str()).is_some_and(|&c| matches!(&parts[c], Part::Confirm { state: ConfirmState::Cancelled, .. }));
                if *status == StepStatus::Failed && declined {
                    i += 1;
                    continue;
                }
                if *status == StepStatus::Failed {
                    let err = detail.as_ref().and_then(|d| d.error.clone()).unwrap_or_default();
                    out.nodes.push(TraceNode {
                        key: i as u64,
                        status: NodeStatus::Error,
                        glyph: Glyph::Warn,
                        label: fill(t(Key::ChatStepFailed), &[("what", trim_ellipsis(&chip.text))]),
                        summary: (!err.is_empty()).then(|| err.lines().next().unwrap_or("").to_string()),
                        body: if err.is_empty() { NodeBody::None } else { NodeBody::Error(err) },
                        default_open: false,
                        confirm: None,
                    });
                    i += 1;
                    continue;
                }
                if !is_read_tool(tool) {
                    // A write: its change / confirmation node stands for it; a running write shows
                    // its present-tense label until then; a no-op write shows a done label.
                    let represented = changed.contains_key(call_id.as_str()) || confirmed.contains_key(call_id.as_str());
                    if !represented {
                        let done = *status == StepStatus::Done;
                        out.nodes.push(TraceNode {
                            key: i as u64,
                            status: if done { NodeStatus::Ok } else { NodeStatus::Running },
                            glyph: step_glyph(tool),
                            label: if done { trim_ellipsis(&chip.text).to_string() } else { chip.text.clone() },
                            summary: summary.clone(),
                            body: NodeBody::None,
                            default_open: false,
                            confirm: None,
                        });
                    }
                    i += 1;
                    continue;
                }
                if *status == StepStatus::Running {
                    out.nodes.push(TraceNode { key: i as u64, status: NodeStatus::Running, glyph: step_glyph(tool), label: chip.text.clone(), summary: None, body: NodeBody::None, default_open: false, confirm: None });
                    i += 1;
                    continue;
                }
                // Consecutive finished reads fold into one node.
                if tool == "read" {
                    let mut group = vec![i];
                    let mut j = i + 1;
                    while let Some(Part::Step { tool: t2, status: StepStatus::Done, chip: c2, .. }) = parts.get(j) {
                        if t2 != "read" || c2.hidden {
                            break;
                        }
                        group.push(j);
                        j += 1;
                    }
                    if group.len() > 1 {
                        let rows: Vec<ResultRow> = group
                            .iter()
                            .filter_map(|&g| match &parts[g] {
                                Part::Step { detail, summary, .. } => {
                                    let r = detail.as_ref().and_then(|d| d.result.clone()).unwrap_or(Value::Null);
                                    let path = r["path"].as_str().map(str::to_string).or_else(|| detail.as_ref().and_then(|d| arg(&d.args, &["path", "note"]).map(str::to_string)))?;
                                    Some(ResultRow { title: r["title"].as_str().map(str::to_string).unwrap_or_else(|| leaf(&path)), path: Some(path), secondary: summary.clone(), folder: false })
                                }
                                _ => None,
                            })
                            .collect();
                        out.nodes.push(TraceNode {
                            key: i as u64,
                            status: NodeStatus::Ok,
                            glyph: Glyph::File,
                            label: plural(Key::ChatStepReadMany, group.len() as i64),
                            summary: None,
                            body: NodeBody::Rows { rows, more: 0 },
                            default_open: false,
                            confirm: None,
                        });
                        i = j;
                        continue;
                    }
                }
                let body = match (tool.as_str(), &result) {
                    ("read", Some(r)) => r["content"].as_str().filter(|c| !c.trim().is_empty()).map(|c| NodeBody::Lines(first_lines(c, 8))).unwrap_or(NodeBody::None),
                    (_, Some(r)) => rows_of(tool, r).map(|(rows, more)| NodeBody::Rows { rows, more }).unwrap_or(NodeBody::None),
                    _ => NodeBody::None,
                };
                out.nodes.push(TraceNode {
                    key: i as u64,
                    status: NodeStatus::Ok,
                    glyph: step_glyph(tool),
                    label: done_label(tool, &args, result.as_ref(), &chip.text),
                    summary: summary.clone(),
                    body,
                    default_open: false,
                    confirm: None,
                });
            }
            Part::Change { change, state } => {
                let title = leaf(change.path.as_str());
                let dest = change.path.parent().map(|p| folder_label(Some(p.as_str()))).unwrap_or_default();
                let (status, summary, open) = match state {
                    // A change the user already confirmed in the dock counts as reviewed.
                    ChangeState::Applied if change.journaled && !confirmed.contains_key(change.call_id.as_str()) => {
                        (NodeStatus::Edit, t(Key::ChatStepEditedHint).to_string(), true)
                    }
                    ChangeState::Applied => (NodeStatus::Ok, String::new(), false),
                    ChangeState::Accepted => (NodeStatus::Ok, t(Key::ChatChangeAccepted).to_string(), false),
                    ChangeState::Undone => (NodeStatus::Dim, t(Key::ChatChangeUndone).to_string(), false),
                    ChangeState::UndoRefused { reason } => (NodeStatus::Ok, fill(t(Key::ChatChangeUndoRefused), &[("reason", reason)]), false),
                };
                out.nodes.push(TraceNode {
                    key: i as u64,
                    status,
                    glyph: if change.op == ChangeOp::Delete { Glyph::Trash } else { Glyph::Pencil },
                    label: change_label(change.op, &title, &dest, 1 + change.also.len()),
                    summary: (!summary.is_empty()).then_some(summary),
                    body: NodeBody::Change(i),
                    default_open: open,
                    confirm: None,
                });
            }
            Part::Confirm { id, op, state } => {
                let what = trim_ellipsis(&op.chip.text).to_string();
                let n = op.paths.len().max(1) as i64;
                let delete = op.reason == ConfirmReason::Delete;
                match state {
                    ConfirmState::Pending => out.nodes.push(TraceNode {
                        key: i as u64,
                        status: NodeStatus::Pending,
                        glyph: if delete { Glyph::Trash } else { Glyph::Warn },
                        label: if delete { plural(Key::ChatStepPendingDelete, n) } else { t(Key::ChatStepPending).to_string() },
                        summary: (!delete).then_some(what),
                        body: NodeBody::None,
                        default_open: false,
                        confirm: Some(id.clone()),
                    }),
                    // Approved: the resulting change node stands for it.
                    ConfirmState::Approved if changed.contains_key(op.call.id()) => {}
                    ConfirmState::Approved => out.nodes.push(TraceNode {
                        key: i as u64,
                        status: NodeStatus::Ok,
                        glyph: Glyph::Check,
                        label: if delete { plural(Key::ChatStepDeleted, n) } else { t(Key::ChatStepConfirmed).to_string() },
                        summary: (!delete).then_some(what),
                        body: NodeBody::None,
                        default_open: false,
                        confirm: None,
                    }),
                    ConfirmState::Cancelled => out.nodes.push(TraceNode {
                        key: i as u64,
                        status: NodeStatus::Dim,
                        glyph: if delete { Glyph::Trash } else { Glyph::Warn },
                        label: t(Key::ChatStepCancelled).to_string(),
                        summary: Some(what),
                        body: NodeBody::None,
                        default_open: false,
                        confirm: None,
                    }),
                }
            }
        }
        i += 1;
    }
    out
}

// -------------------------------------------------------------------------------------------- view

/// Per-message UI state kept by the `MessageList` (survives virtualization).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MsgUi {
    /// User override of the automatic fold (`Some(true)` = expanded).
    pub trace_open: Option<bool>,
    /// User override per node key.
    pub nodes: HashMap<u64, bool>,
    /// Change cards showing every diff line.
    pub diff_all: Vec<u64>,
    /// Error card «Подробности» expanded.
    pub details: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiToggle {
    Trace,
    Node(u64),
    DiffAll(u64),
    Details,
}

/// `(message, toggle)` → the list flips the state (animated, `SageMotion.smooth`).
pub type ToggleFn = Rc<dyn Fn(MessageId, UiToggle)>;

pub struct TraceCtx<'a> {
    pub p: &'a ThemePalette,
    pub msg: &'a Message,
    pub ui: &'a MsgUi,
    pub running: bool,
    pub actions: &'a Rc<ChatActions>,
    pub toggle: &'a ToggleFn,
}

/// Is the trace shown expanded now?
pub fn trace_expanded(l: &MessageLayout, ui: &MsgUi, running: bool) -> bool {
    ui.trace_open.unwrap_or(!l.auto_folded(running))
}

fn node_icon(p: &ThemePalette, n: &TraceNode) -> View {
    let errs = p.error.opacity(0.08);
    let err28 = p.error.opacity(0.28);
    let ac28 = p.ac.opacity(0.28);
    let circle = |fill: Color, stroke: Color, icon: View| {
        ZStack::new(views![Circle::new().fill(fill), Circle::new().stroke_border(stroke, 1.0), icon]).frame(FrameSpec::fixed(19.0, 19.0))
    };
    let inner = match n.status {
        NodeStatus::Running => ZStack::new(views![Circle::new().fill(p.bg).frame(FrameSpec::fixed(15.0, 15.0)), sage_spinner(14.0, Some(p.ac))]).into_view(),
        NodeStatus::Ok => circle(p.bg, p.bd2, glyph(n.glyph, 11.0, p.ac)).into_view(),
        NodeStatus::Error => circle(errs, err28, glyph(Glyph::Warn, 11.0, p.error)).into_view(),
        NodeStatus::Pending => circle(p.bg, p.error, glyph(n.glyph, 11.0, p.error)).into_view(),
        NodeStatus::Edit => circle(p.acs, ac28, glyph(n.glyph, 11.0, p.ac)).into_view(),
        NodeStatus::Dim => circle(p.bg, p.bd2, glyph(n.glyph, 11.0, p.tx2)).into_view(),
        NodeStatus::Note => Circle::new().fill(p.bd2).frame(FrameSpec::fixed(5.0, 5.0)),
    };
    inner.frame(FrameSpec::new().width(27.0).height(28.0))
}

/// Node row (mockup `.node-row`): icon on the line, label, «— summary», chevron.
fn node_row(p: &ThemePalette, n: &TraceNode, open: bool, on_click: Option<Rc<dyn Fn()>>) -> View {
    let p = *p;
    let n = n.clone();
    let expandable = n.expandable();
    let key = n.key;
    stateful(move |scope| {
        let hover = scope.state(|| false);
        let h = hover.clone();
        let label_color = match n.status {
            NodeStatus::Pending => p.error,
            NodeStatus::Dim | NodeStatus::Note => p.tx2,
            _ => p.tx,
        };
        let label = Text::verbatim(n.label.clone())
            .font(sage_font(12.5, FontWeight::Regular))
            .foreground(label_color)
            .line_limit(if n.status == NodeStatus::Note { Some(3) } else { Some(1) });
        let summary = n.summary.as_ref().map(|s| Text::verbatim(format!("— {s}")).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1)));
        let chev = expandable.then(|| glyph(Glyph::Chev, 11.0, p.tx3).rotation_effect(Angle::degrees(if open { 90.0 } else { 0.0 })));
        let content = HStack::new(views![label, summary, Spacer::min_length(0.0), chev])
            .spacing(6.0)
            .padding_edges(Edges::HORIZONTAL, 8.0)
            .frame(FrameSpec::new().min_height(28.0).max_width(f64::INFINITY).alignment(Alignment::LEADING))
            .background(RoundedRectangle::new(6.0).fill(if hover.get() && on_click.is_some() { p.bgh } else { Color::CLEAR }))
            .padding_edges(Edges::LEADING, -6.0);
        let row = HStack::new(views![node_icon(&p, &n), content]).alignment(VAlign::Center).spacing(10.0).on_hover(move |v| h.set(v));
        match on_click.clone() {
            Some(f) => row.content_shape(Rectangle::new()).on_tap(move || f()).cursor(Cursor::PointingHand),
            None => row,
        }
    })
    .id(key)
}

fn nest(p: &ThemePalette, content: View) -> View {
    // CSS `.nest` border 1px sits outside its rows: inset them so the stroke covers none.
    content
        .padding(1.0)
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
        .background(p.bg1)
        .clip_shape(RoundedRectangle::new(Radius::MD))
        .overlay(RoundedRectangle::new(Radius::MD).stroke_border(p.bd, 1.0))
        .padding_insets(EdgeInsets { top: 2.0, leading: 37.0, bottom: 6.0, trailing: 0.0 })
}

fn result_row(p: &ThemePalette, r: &ResultRow, actions: &Rc<ChatActions>) -> View {
    let p = *p;
    let r = r.clone();
    let actions = actions.clone();
    stateful(move |scope| {
        let hover = scope.state(|| false);
        let h = hover.clone();
        let make_scope = (r.folder && hover.get()).then(|| {
            let (a, path) = (actions.clone(), r.path.clone());
            Button::new(
                move || {
                    if let Some(rp) = path.as_deref().and_then(|x| sage_vault::RelPath::new(x).ok()) {
                        (a.on_scope_folder)(rp)
                    }
                },
                Text::verbatim(t(Key::ChatScopeMakeScope)).font(sage_font(11.5, FontWeight::Regular)).foreground(p.ac),
            )
            .button_style(ButtonStyle::Plain)
        });
        let row = HStack::new(views![
            glyph(if r.folder { Glyph::Folder } else { Glyph::File }, 13.0, p.tx3),
            Text::verbatim(r.title.clone()).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx).line_limit(Some(1)),
            r.secondary.as_ref().map(|s| Text::verbatim(s.clone()).font(sage_font(11.0, FontWeight::Regular)).foreground(p.tx3).line_limit(Some(1))),
            Spacer::min_length(0.0),
            make_scope,
        ])
        .alignment(VAlign::Center)
        .spacing(9.0)
        .padding_edges(Edges::HORIZONTAL, 12.0)
        // `.res`: padding 6 12 around a 12.5 px line of the body's 1.45 line height.
        .padding_edges(Edges::VERTICAL, 6.0 + css_leading(&sage_font(12.5, FontWeight::Regular), 12.5 * BODY_LINE_HEIGHT).1)
        .frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING))
        .background(if hover.get() && r.path.is_some() { p.bgh } else { Color::CLEAR })
        .on_hover(move |v| h.set(v));
        match r.path.clone() {
            Some(path) => {
                let a = actions.clone();
                let folder = r.folder;
                row.content_shape(Rectangle::new())
                    .on_tap(move || {
                        let reveal = kit_ui::events::current_modifiers().contains(Modifiers::COMMAND);
                        let target = match sage_vault::RelPath::new(path.trim_end_matches('/')) {
                            Ok(rp) if folder => OpenTarget::Folder(rp),
                            Ok(rp) => OpenTarget::Note(rp),
                            Err(_) => OpenTarget::Href(path.clone()),
                        };
                        (a.on_open)(target, reveal || folder)
                    })
                    .cursor(Cursor::PointingHand)
            }
            None => row,
        }
    })
}

fn node_body(cx: &TraceCtx, n: &TraceNode) -> Option<View> {
    let p = cx.p;
    Some(match &n.body {
        NodeBody::None => return None,
        NodeBody::Reasoning(text) => {
            // `.reason-b`: 12.5 px tx2, line-height 1.55, padding 9 12; at most 12 lines, then scroll.
            let font = sage_font(12.5, FontWeight::Regular);
            let (spacing, half) = css_leading(&font, 12.5 * REASONING_LINE_HEIGHT);
            nest(
                p,
                ScrollView::vertical(Text::verbatim(text.clone()).font(font).foreground(p.tx2).line_spacing(spacing).padding_edges(Edges::HORIZONTAL, 12.0).padding_edges(Edges::VERTICAL, 9.0 + half).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING)))
                    .shows_indicators(false)
                    .frame(FrameSpec::new().max_height(12.0 * 12.5 * REASONING_LINE_HEIGHT + 18.0))
                    .fixed_size_axes(false, true),
            )
        }
        NodeBody::Lines(text) => nest(p, Text::verbatim(text.clone()).font(Font::system_mono(11.5, FontWeight::Regular)).foreground(p.tx2).line_spacing(4.0).padding_edges(Edges::HORIZONTAL, 12.0).padding_edges(Edges::VERTICAL, 9.0).text_selection(true)),
        NodeBody::Error(text) => nest(p, Text::verbatim(text.clone()).font(sage_font(12.5, FontWeight::Regular)).foreground(p.tx2).padding_edges(Edges::HORIZONTAL, 12.0).padding_edges(Edges::VERTICAL, 9.0).text_selection(true)),
        NodeBody::Rows { rows, more } => {
            let mut v: Vec<View> = rows.iter().map(|r| result_row(p, r, cx.actions)).collect();
            if *more > 0 {
                v.push(Text::verbatim(plural(Key::ChatStepMore, *more as i64)).font(sage_font(11.5, FontWeight::Regular)).foreground(p.tx3).padding_edges(Edges::HORIZONTAL, 12.0).padding_edges(Edges::VERTICAL, 6.0));
            }
            nest(p, VStack::new(v).alignment(HAlign::Leading).spacing(0.0).padding_edges(Edges::VERTICAL, 2.0).into_view())
        }
        NodeBody::Change(i) => match cx.msg.parts.get(*i) {
            Some(Part::Change { change, state }) => file_change_card(p, cx.msg.id, n.key, change, state, cx.ui.diff_all.contains(&n.key), cx.actions, cx.toggle)
                .padding_insets(EdgeInsets { top: 2.0, leading: 37.0, bottom: 6.0, trailing: 0.0 }),
            _ => return None,
        },
    })
}

/// The whole trace of a message (or its folded row).
pub fn trace_view(cx: &TraceCtx, l: &MessageLayout) -> Option<View> {
    if l.nodes.is_empty() {
        return None;
    }
    let p = cx.p;
    let id = cx.msg.id;
    let expanded = trace_expanded(l, cx.ui, cx.running);
    let mut rows: Vec<View> = Vec::new();
    let can_fold = !cx.running && l.nodes.iter().any(|n| n.status != NodeStatus::Note);
    let has_header = !expanded || (can_fold && cx.ui.trace_open == Some(true));
    if has_header {
        let (label, summary) = l.fold_row();
        let folded = TraceNode { key: u64::MAX, status: NodeStatus::Ok, glyph: Glyph::Check, label, summary: (!expanded && !summary.is_empty()).then_some(summary), body: NodeBody::Reasoning(String::new()), default_open: false, confirm: None };
        let tg = cx.toggle.clone();
        // The same disclosure row stays under the pointer when the user expands
        // the steps. Only the chevron and the details below it should move.
        rows.push(node_row(p, &folded, expanded, Some(Rc::new(move || tg(id, UiToggle::Trace)))));
    }
    if expanded {
        for n in &l.nodes {
            let open = n.expandable() && cx.ui.nodes.get(&n.key).copied().unwrap_or(n.default_open);
            let click: Option<Rc<dyn Fn()>> = if let Some(cid) = &n.confirm {
                let (a, cid) = (cx.actions.clone(), cid.clone());
                Some(Rc::new(move || (a.on_pending_click)(cid.clone())))
            } else if n.expandable() {
                let (tg, key) = (cx.toggle.clone(), n.key);
                Some(Rc::new(move || tg(id, UiToggle::Node(key))))
            } else {
                None
            };
            // Reveal details within the animated row's own bounds, keeping the
            // neighbouring captions legible all the way through a disclosure.
            let row = node_row(p, n, open, click);
            let body = open.then(|| node_body(cx, n)).flatten().map(|b| {
                b.transition(Transition::opacity().insertion_only()).id(("body", n.key))
            });
            rows.push(VStack::new(views![row, body]).alignment(HAlign::Leading).spacing(1.0).clipped()
                .transition(Transition::opacity().insertion_only()).id(("step", n.key)));
        }
    }
    // Mockup `.trace::before`: x 13, from the header's bottom edge to the middle of the last row
    // (14 pt above the trace's end) — a short stub under ✦ for a single (folded) row too.
    let line = Rectangle::new()
        .fill(p.bd2)
        .width(1.0)
        .max_height_infinity()
        .padding_edges(Edges::BOTTOM, 14.0)
        .offset(13.0, 0.0)
        .allows_hit_testing(false);
    let v = VStack::new(rows).alignment(HAlign::Leading).spacing(1.0).padding_edges(Edges::TOP, 4.0).frame(FrameSpec::new().max_width(f64::INFINITY).alignment(Alignment::LEADING));
    let v = v.background_aligned(line, Alignment::TOP_LEADING);
    // Both captions start on exactly the same line. A cross-fade would draw
    // "Read …" and "1 step" on top of each other. Keep a stable clipping
    // container for the height animation and fade in just the incoming trace.
    let content = v.transition(Transition::opacity_from(0.64).insertion_only()).id(("steps", has_header));
    Some(VStack::new(views![content]).alignment(HAlign::Leading).spacing(0.0).clipped())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sage_tools::{Chip, ChipKind};
    use serde_json::json;

    fn chip(text: &str, summary: Option<&str>) -> Chip {
        Chip { kind: ChipKind::Note, icon: String::new(), text: text.into(), summary: summary.map(str::to_string), target: None, hidden: false }
    }

    fn step(id: &str, tool: &str, status: StepStatus, args: Value, result: Option<Value>) -> Part {
        Part::Step {
            call_id: id.into(),
            tool: tool.into(),
            chip: chip("Читаю «X»…", Some("3 строки")),
            status,
            summary: Some("3 строки".into()),
            detail: Some(sage_ai::StepDetail { args, result, error: None, cached: false, prerun: false }),
        }
    }

    #[test]
    fn consecutive_reads_fold_and_answer_follows_trace() {
        sage_core::localization::set_language(sage_core::localization::AppLanguage::Ru);
        let mut m = Message::assistant();
        m.parts = vec![
            Part::Text { markdown: "Смотрю.".into() },
            step("a", "read", StepStatus::Done, json!({"path": "A.md"}), Some(json!({"path": "A.md", "title": "A"}))),
            step("b", "read", StepStatus::Done, json!({"path": "B.md"}), Some(json!({"path": "B.md", "title": "B"}))),
            Part::Text { markdown: "Ответ.".into() },
        ];
        let l = layout(&m);
        assert_eq!(l.nodes.len(), 2, "{:?}", l.nodes);
        assert_eq!(l.nodes[0].status, NodeStatus::Note);
        assert_eq!(l.nodes[1].label, "Прочитал 2 заметки");
        assert_eq!(l.answer, vec![3]);
        assert!(l.auto_folded(false) && !l.auto_folded(true));
        assert_eq!(l.fold_row().0, "1 шаг");
    }

    #[test]
    fn failed_step_keeps_trace_open() {
        let mut m = Message::assistant();
        let mut s = step("a", "search", StepStatus::Failed, json!({"query": "x"}), None);
        if let Part::Step { detail: Some(d), .. } = &mut s {
            d.error = Some("index not ready".into());
        }
        m.parts = vec![s, Part::Text { markdown: "ok".into() }];
        let l = layout(&m);
        assert_eq!(l.nodes[0].status, NodeStatus::Error);
        assert!(l.keeps_open() && !l.auto_folded(false));
    }

    #[test]
    fn list_rows_and_past_tense() {
        sage_core::localization::set_language(sage_core::localization::AppLanguage::Ru);
        let res = json!({"path": "Work/W/Meetings", "entries": [
            {"path": "Work/W/Meetings/Архив", "kind": "folder", "title": "Архив", "note_count": 5},
            {"path": "Work/W/Meetings/a.md", "kind": "note", "title": "a", "modified": "4 нояб"}], "total": 2});
        let mut m = Message::assistant();
        m.parts = vec![step("l", "list", StepStatus::Done, json!({"path": "Work/W/Meetings"}), Some(res))];
        let l = layout(&m);
        assert_eq!(l.nodes[0].label, "Посмотрел Work/W/Meetings");
        let NodeBody::Rows { rows, more } = &l.nodes[0].body else { panic!() };
        assert_eq!((rows.len(), *more), (2, 0));
        assert!(rows[0].folder && rows[0].secondary.as_deref() == Some("5 заметок"));
    }
}

//! Public value types of the tool layer (`ARCHITECTURE.md` §6.5).

use std::fmt;

use sage_vault::{Etag, RelPath};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolClass {
    /// Never confirmed.
    Read,
    /// Applied immediately with a change record + undo (single note); some shapes need confirmation.
    Write,
    /// Always confirmed (delete).
    Destructive,
}

/// Intent classes for per-step tool subsets (small models choose among 4–6 tools, spec 02 R17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    /// get_context, list, tree
    Navigate,
    /// read, frontmatter
    Read,
    /// search
    Search,
    /// find_by_date
    Date,
    /// create_note, edit, append, set_frontmatter, add_tag, remove_tag, create_folder
    Write,
    /// move, rename, create_folder
    Organize,
    /// delete
    Delete,
    /// links, tags, notes_with_tag, frontmatter
    Meta,
    /// git_log, git_diff, git_show
    History,
}

/// One tool definition. `params` is a JSON Schema (object/string/integer/boolean/array/enum).
#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub class: ToolClass,
    /// One line, English, for small models.
    pub summary: &'static str,
    /// Full description for cloud models.
    pub description: &'static str,
    pub params: Value,
    /// Params naming an EXISTING vault path (grammar trie of existing paths + resolution).
    pub path_params: &'static [&'static str],
    /// Params naming a NEW path (created/destination name; not constrained to existing paths).
    pub new_path_params: &'static [&'static str],
    pub intents: &'static [Intent],
}

/// Selection of specs for one request/step. `None` fields do not filter.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolFilter {
    pub classes: Option<Vec<ToolClass>>,
    pub intents: Option<Vec<Intent>>,
    pub names: Option<Vec<String>>,
}

impl ToolFilter {
    pub fn all() -> ToolFilter {
        ToolFilter::default()
    }

    pub fn read_only() -> ToolFilter {
        ToolFilter { classes: Some(vec![ToolClass::Read]), ..ToolFilter::default() }
    }

    pub fn intents(intents: &[Intent]) -> ToolFilter {
        ToolFilter { intents: Some(intents.to_vec()), ..ToolFilter::default() }
    }

    pub fn names(names: &[&str]) -> ToolFilter {
        ToolFilter { names: Some(names.iter().map(|s| s.to_string()).collect()), ..ToolFilter::default() }
    }

    pub fn matches(&self, spec: &ToolSpec) -> bool {
        self.classes.as_ref().is_none_or(|c| c.contains(&spec.class))
            && self.intents.as_ref().is_none_or(|i| spec.intents.iter().any(|x| i.contains(x)))
            && self.names.as_ref().is_none_or(|n| n.iter().any(|x| x == spec.name))
    }
}

/// A tool call as produced by a model (any engine).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub args: Value,
}

impl ToolCall {
    pub fn new(id: impl Into<String>, name: impl Into<String>, args: Value) -> ToolCall {
        ToolCall { id: id.into(), name: name.into(), args }
    }
}

/// A schema-checked, coerced call (only [`crate::ToolRegistry::validate`] makes one).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValidCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) args: serde_json::Map<String, Value>,
}

impl ValidCall {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn args(&self) -> &serde_json::Map<String, Value> {
        &self.args
    }
}

/// Who is calling: the in-app chat (writes toggle), the eval harness, tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permissions {
    InApp { writes: bool },
    Eval,
    Test,
}

impl Permissions {
    pub fn writes_allowed(self) -> bool {
        !matches!(self, Permissions::InApp { writes: false })
    }
}

/// The user-chosen chat scope (chip next to the input).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Vault,
    Folder(RelPath),
    Note(RelPath),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub note: RelPath,
    pub text: String,
    /// 1-based inclusive line range when known.
    pub lines: Option<(u32, u32)>,
}

/// Sidebar sort (`sage.sidebar.sort`): name (folders first) or modified (folders by newest descendant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    Name,
    Modified,
}

/// One agent turn (one assistant answer). The journal groups changes by turn.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TurnId(pub String);

impl TurnId {
    /// A fresh unique id (UUID v4, lowercase).
    pub fn new() -> TurnId {
        TurnId(uuid::Uuid::new_v4().to_string())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for TurnId {
    fn default() -> Self {
        TurnId::new()
    }
}

impl From<String> for TurnId {
    fn from(s: String) -> Self {
        TurnId(s)
    }
}

impl fmt::Display for TurnId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One journaled change: `<turn>/<n>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ChangeId(pub String);

impl ChangeId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ChangeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeOp {
    Create,
    Edit,
    Overwrite,
    Append,
    Frontmatter,
    CreateFolder,
    Move,
    Rename,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Hunk,
    Context,
    Added,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

/// Compact unified diff of one note change (for the change card).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DiffPreview {
    pub lines: Vec<DiffLine>,
    pub added: u32,
    pub removed: u32,
    /// Lines of the full unified diff (before capping).
    pub total_lines: u32,
    pub truncated: bool,
}

/// What a write did (change card; undo via [`crate::Journal::undo_change`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChangeRecord {
    pub id: ChangeId,
    pub op: ChangeOp,
    /// The note/folder the change is about (after the change; for delete: the first deleted path).
    pub path: RelPath,
    /// Previous location (move/rename).
    pub from: Option<RelPath>,
    /// Every other path touched by the same change (link rewrites, extra moved/deleted items).
    pub also: Vec<RelPath>,
    pub diff: Option<DiffPreview>,
    pub call_id: String,
    pub turn: Option<TurnId>,
    /// False when no journal was bound (tests): not undoable.
    pub journaled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChipKind {
    Context,
    Folder,
    Note,
    Search,
    Link,
    Tag,
    History,
    Write,
    Delete,
}

/// UI label of a step card. `text` = localized running label, `summary` = localized result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chip {
    pub kind: ChipKind,
    pub icon: String,
    pub text: String,
    pub summary: Option<String>,
    pub target: Option<String>,
    /// `get_context` is not shown.
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmReason {
    Delete,
    /// More than [`crate::BULK_LIMIT`] items.
    Bulk,
    FolderMove,
    FolderRename,
    /// `edit` with `replace_all` (whole-note overwrite).
    Overwrite,
}

/// A destructive/bulk operation waiting for the user's confirmation (exact paths listed).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingOp {
    /// Confirm id.
    pub id: String,
    pub call: ValidCall,
    pub reason: ConfirmReason,
    /// Exact affected paths (sources).
    pub paths: Vec<RelPath>,
    /// Destination folder (move) or new path (rename).
    pub to: Option<RelPath>,
    /// Notes inside affected folders (recursive count), for the confirm card.
    pub notes_inside: u32,
    /// Etags of affected notes at proposal time; applying refuses when any changed.
    pub etags: Vec<(RelPath, Option<Etag>)>,
    /// English summary shown to the model.
    pub summary: String,
    pub chip: Chip,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ToolOutcome {
    Done {
        /// Compact text for the model (token-capped).
        model_text: String,
        /// Structured result (MCP `structuredContent`).
        data: Value,
        chip: Chip,
        change: Option<ChangeRecord>,
        truncated: bool,
        next_offset: Option<usize>,
    },
    /// Destructive class, bulk > 5 items, folder move/rename, whole-note overwrite.
    NeedsConfirmation(PendingOp),
    /// Shown to the model as a tool result; never fatal to the turn.
    Failed(ToolError),
}

impl ToolOutcome {
    pub fn change(&self) -> Option<&ChangeRecord> {
        match self {
            ToolOutcome::Done { change, .. } => change.as_ref(),
            _ => None,
        }
    }

    pub fn is_failed(&self) -> bool {
        matches!(self, ToolOutcome::Failed(_))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub enum ToolError {
    NotFound { path: String, suggestions: Vec<RelPath> },
    Ambiguous { query: String, candidates: Vec<RelPath> },
    OutsideVault,
    ReadOnlyPath,
    NotMarkdown,
    Exists(RelPath),
    StaleEtag { current: Etag },
    AnchorNotFound { old: String },
    /// `matches`: where the anchor occurs (first [`MAX_ANCHOR_MATCHES`]), so the model can call again with a `line`
    /// / `occurrence` hint; empty when the anchor kind takes no hint (append's `under_heading`).
    AnchorNotUnique { old: String, count: usize, matches: Vec<AnchorMatch> },
    InvalidArgs { message: String, schema_hint: String },
    TooLarge { limit: usize },
    WritesDisabled,
    Io(String),
    Cancelled,
}

/// Max occurrences listed in [`ToolError::AnchorNotUnique`].
pub const MAX_ANCHOR_MATCHES: usize = 10;

/// One occurrence of an ambiguous edit anchor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorMatch {
    /// 1-based, in note order (the `occurrence` hint).
    pub occurrence: usize,
    /// 1-based line where the match starts, numbered like `read` (the `line` hint).
    pub line: usize,
    /// That line, clipped around the match.
    pub context: String,
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}

fn list_paths(ps: &[RelPath]) -> String {
    ps.iter().map(|p| format!("  - {p}")).collect::<Vec<_>>().join("\n")
}

impl fmt::Display for ToolError {
    /// English, model-facing (says what happened and what to do next).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToolError::NotFound { path, suggestions } if suggestions.is_empty() => write!(
                f,
                "Not found: `{path}`, and nothing with a similar name exists. Tell the user it does not exist, or use \
list or search to look elsewhere."
            ),
            ToolError::NotFound { path, suggestions } => {
                write!(f, "Not found: `{path}`. Did you mean:\n{}", list_paths(suggestions))
            }
            ToolError::Ambiguous { query, candidates } => write!(
                f,
                "Ambiguous: `{query}` matches {} paths. Unless the user's words already decide it, do not pick one: \
show these to the user and ask which one they mean (then call again with that exact path):\n{}",
                candidates.len(),
                list_paths(candidates)
            ),
            ToolError::OutsideVault => f.write_str("Path is outside the vault. Use paths relative to the vault root."),
            ToolError::ReadOnlyPath => {
                f.write_str("This path is read-only (hidden folders like .git/.obsidian and assets/ cannot be changed).")
            }
            ToolError::NotMarkdown => f.write_str("Only Markdown notes (.md) can be written."),
            ToolError::Exists(p) => write!(
                f,
                "Already exists: `{p}`. Nothing was changed. Tell the user it already exists; use another name (or \
unique: true) only if the user asks for a separate copy."
            ),
            ToolError::StaleEtag { current } => write!(
                f,
                "The note changed since you read it (current etag {}). Read it again and retry.",
                current.as_str()
            ),
            ToolError::AnchorNotFound { old } => write!(
                f,
                "Text to replace was not found: \"{}\". Read the note again and copy the exact text (without line numbers).",
                clip(old, 120)
            ),
            ToolError::AnchorNotUnique { old, count, matches } if matches.is_empty() => write!(
                f,
                "Text to replace occurs {count} times: \"{}\". Include more surrounding text so it is unique.",
                clip(old, 120)
            ),
            ToolError::AnchorNotUnique { old, count, matches } => {
                write!(
                    f,
                    "Text to replace occurs {count} times: \"{}\". Nothing was changed. Pick the occurrence the user's \
words point to (e.g. the paragraph or line they named) and call edit again with the same `old` and `new` plus `line` \
set to its line number (or include more surrounding text so `old` is unique). If nothing decides it, ask the user \
which one. Occurrences:",
                    clip(old, 120)
                )?;
                for m in matches {
                    write!(f, "\n  - line {}: {}", m.line, m.context)?;
                }
                if *count > matches.len() {
                    write!(f, "\n  - … {} more", count - matches.len())?;
                }
                Ok(())
            }
            ToolError::InvalidArgs { message, schema_hint } => write!(f, "Invalid arguments: {message}. Expected: {schema_hint}"),
            ToolError::TooLarge { limit } => write!(f, "Too large (limit {limit} bytes)."),
            ToolError::WritesDisabled => f.write_str("Changes are turned off for this chat. Tell the user what you would change."),
            ToolError::Io(m) => write!(f, "File error: {m}"),
            ToolError::Cancelled => f.write_str("Cancelled."),
        }
    }
}

impl std::error::Error for ToolError {}

impl ToolError {
    pub(crate) fn invalid(message: impl Into<String>, schema_hint: impl Into<String>) -> ToolError {
        ToolError::InvalidArgs { message: message.into(), schema_hint: schema_hint.into() }
    }

    /// Structured form (`structuredContent` of an `isError` result).
    pub fn to_json(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Value::Object(m) = &mut v {
            m.insert("message".into(), Value::String(self.to_string()));
        } else {
            v = serde_json::json!({"error": v, "message": self.to_string()});
        }
        v
    }
}

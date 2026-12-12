//! Tool implementations. Each returns [`Res`]; the registry adds chips and builds outcomes.

mod find;
mod git;
mod organize;
mod read;
pub use read::paragraph_body;
mod write;

use sage_vault::{Etag, RelPath, VaultError};
use serde_json::{Map, Value};

use crate::ctx::ToolCtx;
use crate::types::{ChangeRecord, ConfirmReason, ToolError};

pub(crate) struct Done {
    pub text: String,
    pub data: Value,
    pub change: Option<ChangeRecord>,
    pub truncated: bool,
    pub next_offset: Option<usize>,
}

impl Done {
    pub fn new(text: String, data: Value) -> Done {
        Done { text, data, change: None, truncated: false, next_offset: None }
    }
}

/// A confirmation request (the registry wraps it into a [`crate::PendingOp`]).
pub(crate) struct Confirm {
    pub reason: ConfirmReason,
    pub paths: Vec<RelPath>,
    pub to: Option<RelPath>,
    pub notes_inside: u32,
    pub etags: Vec<(RelPath, Option<Etag>)>,
    pub summary: String,
}

pub(crate) enum Res {
    Done(Done),
    Confirm(Confirm),
}

pub(crate) type R = Result<Res, ToolError>;

/// Typed access to validated args.
pub(crate) struct A<'a>(pub &'a Map<String, Value>);

impl A<'_> {
    pub fn str(&self, k: &str) -> Option<&str> {
        self.0.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
    }
    /// Raw string (not trimmed; content may be whitespace-significant).
    pub fn text(&self, k: &str) -> Option<&str> {
        self.0.get(k).and_then(Value::as_str)
    }
    pub fn uint(&self, k: &str) -> Option<usize> {
        self.0.get(k).and_then(Value::as_i64).map(|n| n.max(0) as usize)
    }
    pub fn flag(&self, k: &str) -> bool {
        self.0.get(k).and_then(Value::as_bool).unwrap_or(false)
    }
    pub fn strs(&self, k: &str) -> Vec<String> {
        self.0.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(|s| s.to_string()).collect()).unwrap_or_default()
    }
}

pub(crate) fn vault_err(e: VaultError) -> ToolError {
    match e {
        VaultError::OutsideVault => ToolError::OutsideVault,
        VaultError::NotFound(p) => ToolError::NotFound { path: p.to_string(), suggestions: Vec::new() },
        VaultError::Exists(p) | VaultError::NameTaken(p) => ToolError::Exists(p),
        VaultError::StaleEtag { current } => ToolError::StaleEtag { current },
        VaultError::NotUtf8(p) => ToolError::Io(format!("`{p}` is not UTF-8 text")),
        VaultError::RootNotAllowed => ToolError::ReadOnlyPath,
        other => ToolError::Io(other.to_string()),
    }
}

/// Runs one validated call. `confirmed` = the user approved the pending op.
pub(crate) fn run(name: &str, args: &Map<String, Value>, call_id: &str, ctx: &ToolCtx, confirmed: bool) -> R {
    if ctx.cancel.is_cancelled() {
        return Err(ToolError::Cancelled);
    }
    let a = A(args);
    match name {
        "get_context" => read::get_context(ctx),
        "list" => read::list(ctx, &a),
        "tree" => read::tree(ctx, &a),
        "read" => read::read(ctx, &a),
        "frontmatter" => read::frontmatter(ctx, &a),
        "search" => find::search(ctx, &a),
        "find_by_date" => find::find_by_date(ctx, &a),
        "links" => find::links(ctx, &a),
        "tags" => find::tags(ctx, &a),
        "notes_with_tag" => find::notes_with_tag(ctx, &a),
        "git_log" => git::log(ctx, &a),
        "git_diff" => git::diff(ctx, &a),
        "git_show" => git::show(ctx, &a),
        "create_note" => write::create_note(ctx, &a, call_id),
        "edit" => write::edit(ctx, &a, call_id, confirmed),
        "append" => write::append(ctx, &a, call_id),
        "set_frontmatter" => write::set_frontmatter(ctx, &a, call_id),
        "add_tag" => write::add_tag(ctx, &a, call_id),
        "remove_tag" => write::remove_tag(ctx, &a, call_id),
        "create_folder" => write::create_folder(ctx, &a, call_id),
        "move" => organize::move_items(ctx, &a, call_id, confirmed),
        "rename" => organize::rename(ctx, &a, call_id, confirmed),
        "delete" => organize::delete(ctx, &a, call_id, confirmed),
        other => Err(ToolError::invalid(format!("unknown tool `{other}`"), "a tool from tools/list")),
    }
}

pub(crate) use write::Writer;

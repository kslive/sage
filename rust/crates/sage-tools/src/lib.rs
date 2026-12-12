//! `sage-tools` — Sage's INTERNAL MCP tool layer (`ARCHITECTURE.md` §6.5, spec 02 Part C): the single
//! implementation of vault operations for every agent engine (local and cloud), the eval harness
//! and tests. Tool catalog with JSON schemas, path resolution that stops and asks on ambiguity,
//! sandbox, undo journal, workspace block, and the in-process MCP server
//! ([`mcp::InternalServer`], served through `kit_mcp::Dispatcher`). API: `crates/sage-tools/API.md`.

mod chips;
mod ctx;
mod diff;
pub mod journal;
pub mod mcp;
mod registry;
pub mod render;
mod resolve;
mod schema;
pub mod specs;
mod tools;
mod types;
mod workspace;

pub use ctx::{ToolCtx, TurnBinding};
pub use diff::preview as diff_preview;
pub use journal::{Journal, UndoError, content_hash};
pub use mcp::{CallReply, InternalServer, outcome_output};
pub use registry::ToolRegistry;
pub use resolve::{NewPath, Want, check_writable_folder, check_writable_note, resolve, resolve_folder, resolve_new, resolve_note};
pub use schema::hint as schema_hint;
pub use specs::BULK_LIMIT;
pub use tools::paragraph_body;
pub use types::{
    AnchorMatch, ChangeId, ChangeOp, ChangeRecord, Chip, ChipKind, ConfirmReason, DiffKind, DiffLine, DiffPreview, Intent, PendingOp, Permissions,
    Scope, Selection, SortOrder, ToolCall, ToolClass, ToolError, ToolFilter, ToolOutcome, ToolSpec, TurnId, ValidCall,
};
pub use workspace::{CLOUD_BUDGET, SMALL_BUDGET, estimate_tokens, workspace_block};

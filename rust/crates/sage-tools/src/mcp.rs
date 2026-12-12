//! The internal MCP server (`ARCHITECTURE.md` §6.5): every engine of the in-app agent talks to the
//! vault only through `tools/list` + `tools/call` here. In-process; one server per agent turn, bound
//! to where the user is ([`TurnBinding`]).

use std::collections::HashMap;
use std::sync::Mutex;

use kit_mcp::{Dispatcher, ServerInfo, ToolOutput, ToolResult, ToolSet, call_result};
use serde_json::{Map, Value, json};

pub use crate::ctx::TurnBinding;
use crate::ctx::ToolCtx;
use crate::registry::ToolRegistry;
use crate::render;
use crate::types::{Chip, PendingOp, ToolCall, ToolClass, ToolFilter, ToolOutcome};
use crate::workspace::workspace_block;

/// Result of one call: the MCP `CallToolResult` (what the model sees: `content`, `structuredContent`,
/// `isError`; host data in `_meta`) and the typed outcome (UI: chip, change, confirmation).
#[derive(Debug, Clone, PartialEq)]
pub struct CallReply {
    pub result: Value,
    pub outcome: ToolOutcome,
    /// Identical call earlier in this turn: the earlier outcome was returned with a hint.
    pub cached: bool,
}

const REPEAT_HINT: &str =
    "\n(Same call as earlier in this answer — the result is repeated. Use it instead of calling again.)";

pub struct InternalServer {
    registry: ToolRegistry,
    binding: TurnBinding,
    memo: Mutex<HashMap<String, (ToolClass, ToolOutcome)>>,
    calls: std::sync::atomic::AtomicU64,
}

/// The `ToolOutput` (→ MCP result) of an outcome.
pub fn outcome_output(o: &ToolOutcome) -> ToolOutput {
    match o {
        ToolOutcome::Done { model_text, data, chip, change, truncated, next_offset } => {
            ToolOutput::with_structured(model_text.clone(), data.clone()).with_meta(json!({
                "sage/chip": chip, "sage/change": change, "sage/truncated": truncated, "sage/next_offset": next_offset,
            }))
        }
        ToolOutcome::NeedsConfirmation(op) => {
            let mut text = format!("Waiting for the user's confirmation: {}.", op.summary);
            for p in op.paths.iter().take(20) {
                text.push_str(&format!("\n- {p}"));
            }
            if op.paths.len() > 20 {
                text.push_str(&format!("\n… {} more", op.paths.len() - 20));
            }
            text.push_str("\nThe user sees a confirmation card with these exact paths. Do not call this tool again; tell the user what will happen.");
            ToolOutput::with_structured(
                text,
                json!({"status": "needs_confirmation", "confirm_id": op.id, "reason": op.reason, "paths": op.paths, "to": op.to, "notes_inside": op.notes_inside}),
            )
            .with_meta(json!({"sage/pending": op, "sage/chip": op.chip}))
        }
        ToolOutcome::Failed(e) => ToolOutput::error(e.to_string(), Some(e.to_json())),
    }
}

impl InternalServer {
    pub fn new(registry: ToolRegistry, binding: TurnBinding) -> InternalServer {
        InternalServer { registry, binding, memo: Mutex::new(HashMap::new()), calls: std::sync::atomic::AtomicU64::new(0) }
    }

    pub fn registry(&self) -> &ToolRegistry {
        &self.registry
    }

    pub fn binding(&self) -> &TurnBinding {
        &self.binding
    }

    pub fn ctx(&self) -> ToolCtx<'_> {
        self.binding.ctx()
    }

    /// MCP tool definitions for `filter`; write/destructive tools are left out when writes are off.
    pub fn definitions(&self, filter: &ToolFilter) -> Vec<Value> {
        let writes = self.binding.permissions.writes_allowed();
        let specs: Vec<_> = self.registry.specs(filter).into_iter().filter(|s| writes || s.class == ToolClass::Read).collect();
        render::mcp(&specs).as_array().cloned().unwrap_or_default()
    }

    pub fn workspace_block(&self, budget_tokens: usize) -> String {
        workspace_block(&self.ctx(), budget_tokens)
    }

    pub fn running_chip(&self, call: &ToolCall) -> Chip {
        self.registry.running_chip(call, self.binding.language)
    }

    /// `tools/call`: validate → (repeat cache) → execute.
    pub fn call(&self, call: &ToolCall) -> CallReply {
        let valid = match self.registry.validate(call) {
            Ok(v) => v,
            Err(e) => {
                let outcome = ToolOutcome::Failed(e);
                return CallReply { result: call_result(Ok(outcome_output(&outcome))), outcome, cached: false };
            }
        };
        let class = self.registry.spec(valid.name()).map(|s| s.class).unwrap_or(ToolClass::Read);
        let key = format!("{}|{}", valid.name(), Value::Object(valid.args().clone()));
        if let Some((_, prev)) = self.memo.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned() {
            let outcome = match prev {
                ToolOutcome::Done { mut model_text, data, chip, change: _, truncated, next_offset } => {
                    model_text.push_str(REPEAT_HINT);
                    // The change card was shown for the first call; a repeat must not add another.
                    ToolOutcome::Done { model_text, data, chip, change: None, truncated, next_offset }
                }
                other => other,
            };
            let mut out = outcome_output(&outcome);
            if !out.text.ends_with(REPEAT_HINT) {
                out.text.push_str(REPEAT_HINT);
            }
            return CallReply { result: call_result(Ok(out)), outcome, cached: true };
        }
        let ctx = self.ctx();
        let outcome = self.registry.execute(valid, &ctx);
        self.remember(key, class, &outcome);
        CallReply { result: call_result(Ok(outcome_output(&outcome))), outcome, cached: false }
    }

    /// Applies a confirmed pending operation (the user pressed «Удалить в Корзину» / «Перенести»).
    pub fn apply_confirmed(&self, op: &PendingOp) -> CallReply {
        let ctx = self.ctx();
        let outcome = self.registry.apply_confirmed(op.clone(), &ctx);
        let class = self.registry.spec(op.call.name()).map(|s| s.class).unwrap_or(ToolClass::Write);
        let key = format!("{}|{}", op.call.name(), Value::Object(op.call.args().clone()));
        self.remember(key, class, &outcome);
        CallReply { result: call_result(Ok(outcome_output(&outcome))), outcome, cached: false }
    }

    fn remember(&self, key: String, class: ToolClass, outcome: &ToolOutcome) {
        let mut memo = self.memo.lock().unwrap_or_else(|e| e.into_inner());
        let wrote = class != ToolClass::Read && matches!(outcome, ToolOutcome::Done { change: Some(_), .. });
        if wrote {
            // Reads and failed calls may now come out differently; applied writes stay cached so a
            // repeat is never applied twice.
            memo.retain(|_, (c, o)| *c != ToolClass::Read && !o.is_failed());
        }
        if !matches!(outcome, ToolOutcome::Failed(crate::types::ToolError::Cancelled)) {
            memo.insert(key, (class, outcome.clone()));
        }
    }

    /// A JSON-RPC dispatcher over this server (`tools/list` / `tools/call` request objects).
    pub fn dispatcher(self) -> Dispatcher<InternalServer> {
        Dispatcher::new(ServerInfo::new("sage", "Sage vault", env!("CARGO_PKG_VERSION")), self)
    }
}

impl ToolSet for InternalServer {
    fn instructions(&self) -> String {
        format!(
            "Tools over the user's Markdown vault. Paths are relative to the vault root (\"/\" = root) or to the current folder `{}`; notes end with .md. Ambiguous or unknown paths return an error listing candidates — pick one, never guess. Writes are applied with undo; delete and bulk/folder moves ask the user first.",
            if self.binding.cwd.is_root() { "/".to_string() } else { self.binding.cwd.to_string() }
        )
    }

    fn definitions(&self) -> Vec<Value> {
        InternalServer::definitions(self, &ToolFilter::all())
    }

    fn call(&self, name: &str, args: &Map<String, Value>) -> ToolResult {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let reply = InternalServer::call(self, &ToolCall::new(format!("mcp-{n}"), name, Value::Object(args.clone())));
        let mut out = outcome_output(&reply.outcome);
        if reply.cached && !out.text.ends_with(REPEAT_HINT) {
            out.text.push_str(REPEAT_HINT);
        }
        Ok(out)
    }
}

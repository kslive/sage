//! The registry: the only implementation of vault operations for agents (spec 02 R1).

use sage_core::localization::AppLanguage;

use crate::chips;
use crate::ctx::ToolCtx;
use crate::schema;
use crate::specs;
use crate::tools::{self, Res};
use crate::types::{Chip, PendingOp, ToolCall, ToolClass, ToolError, ToolFilter, ToolOutcome, ToolSpec, ValidCall};

/// The standard tool set. `Clone + Send + Sync` (the catalog is a static).
#[derive(Debug, Clone, Copy, Default)]
pub struct ToolRegistry;

impl ToolRegistry {
    pub fn standard() -> ToolRegistry {
        ToolRegistry
    }

    /// Specs matching `filter`, in catalog order.
    pub fn specs(&self, filter: &ToolFilter) -> Vec<&'static ToolSpec> {
        specs::catalog().iter().filter(|s| filter.matches(s)).collect()
    }

    pub fn spec(&self, name: &str) -> Option<&'static ToolSpec> {
        specs::spec(name)
    }

    /// Schema check + coercion. Unknown tool → `InvalidArgs` listing the tool names. Never panics.
    pub fn validate(&self, call: &ToolCall) -> Result<ValidCall, ToolError> {
        let name = call.name.trim();
        let Some(spec) = specs::spec(name) else {
            let names: Vec<&str> = specs::catalog().iter().map(|s| s.name).collect();
            return Err(ToolError::invalid(format!("unknown tool `{}`", call.name), format!("one of: {}", names.join(", "))));
        };
        let args = schema::validate(spec, &call.args)?;
        Ok(ValidCall { id: call.id.clone(), name: spec.name.to_string(), args })
    }

    /// The step-card label while `call` runs.
    pub fn running_chip(&self, call: &ToolCall, lang: AppLanguage) -> Chip {
        chips::running(call.name.trim(), &call.args, lang)
    }

    /// Runs a validated call. Blocking (file I/O): call off main.
    pub fn execute(&self, call: ValidCall, ctx: &ToolCtx) -> ToolOutcome {
        self.run(&call, ctx, false)
    }

    /// Applies an operation the user confirmed. Refused (`StaleEtag`) when an affected note changed
    /// since the proposal.
    pub fn apply_confirmed(&self, mut op: PendingOp, ctx: &ToolCtx) -> ToolOutcome {
        // A short name can point elsewhere after a refresh (a new root-level "Inbox", for
        // instance). Bind the approved action to exactly the paths the user actually saw.
        let snap = ctx.vault.refresh();
        let mut inside = 0u32;
        for path in &op.paths {
            let Some(id) = snap.find(path) else {
                return ToolOutcome::Failed(ToolError::NotFound {path: path.to_string(), suggestions: Vec::new()});
            };
            if snap.node(id).is_folder() {
                inside += snap.node(id).recursive_notes;
            }
        }
        if inside != op.notes_inside {
            return ToolOutcome::Failed(ToolError::invalid("folder contents changed during confirmation", "request a new confirmation"));
        }
        let exact = |p: &sage_vault::RelPath| format!("/{}", p.as_str().replace('%', "%25"));
        if matches!(op.call.name.as_str(), "move" | "delete") {
            op.call.args.insert("paths".into(), serde_json::json!(op.paths.iter().map(exact).collect::<Vec<_>>()));
            if op.call.name == "move" && let Some(dest) = &op.to {
                op.call.args.insert("to_folder".into(), serde_json::json!(exact(dest)));
            }
        } else if let Some(path) = op.paths.first() {
            op.call.args.insert("path".into(), serde_json::json!(exact(path)));
        }
        for (p, etag) in &op.etags {
            let now = ctx.vault.etag(p).ok();
            if now != *etag {
                return match now {
                    Some(current) => ToolOutcome::Failed(ToolError::StaleEtag { current }),
                    None => ToolOutcome::Failed(ToolError::NotFound { path: p.to_string(), suggestions: Vec::new() }),
                };
            }
        }
        self.run(&op.call, ctx, true)
    }

    fn run(&self, call: &ValidCall, ctx: &ToolCtx, confirmed: bool) -> ToolOutcome {
        let Some(spec) = specs::spec(&call.name) else {
            return ToolOutcome::Failed(ToolError::invalid(format!("unknown tool `{}`", call.name), "a tool from tools/list"));
        };
        if spec.class != ToolClass::Read && !ctx.permissions.writes_allowed() {
            return ToolOutcome::Failed(ToolError::WritesDisabled);
        }
        let mut chip = chips::running(&call.name, &serde_json::Value::Object(call.args.clone()), ctx.language);
        match tools::run(&call.name, &call.args, &call.id, ctx, confirmed) {
            Ok(Res::Done(d)) => {
                chip.summary = match &d.change {
                    Some(c) => c.diff.as_ref().map(|df| format!("+{} −{}", df.added, df.removed)),
                    None => chips::summary(&call.name, &d.data, ctx.language),
                };
                ToolOutcome::Done {
                    model_text: d.text,
                    data: d.data,
                    chip,
                    change: d.change,
                    truncated: d.truncated,
                    next_offset: d.next_offset,
                }
            }
            Ok(Res::Confirm(c)) => ToolOutcome::NeedsConfirmation(PendingOp {
                id: uuid::Uuid::new_v4().to_string(),
                call: call.clone(),
                reason: c.reason,
                paths: c.paths,
                to: c.to,
                notes_inside: c.notes_inside,
                etags: c.etags,
                summary: c.summary,
                chip,
            }),
            Err(e) => ToolOutcome::Failed(e),
        }
    }
}

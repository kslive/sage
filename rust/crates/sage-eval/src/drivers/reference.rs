//! `reference` engine: each turn's reference plan executed on the internal MCP server (`tools/call` semantics,
//! confirmations, journal, undo) with a composed answer. Validates scenarios + the tool layer without a model, and
//! precomputes the final answers the scripted / mock-cloud providers replay.

use super::compose::{self, Step, StepResult};
use super::{error_kind, finish_rec, language, open_vault, rel, scope, tool_error_kind, OpenVault};
use crate::driver::{Driver, SessionSetup};
use crate::metrics::EngineSpec;
use crate::scenario::{ConfirmPolicy, Lang, Turn};
use crate::trace::{ConfirmRec, ToolCallRec, TurnTrace};
use chrono::{DateTime, FixedOffset};
use sage_tools::mcp::{InternalServer, TurnBinding};
use sage_tools::{Journal, Permissions, Scope, ToolCall, ToolOutcome, ToolRegistry, TurnId};
use sage_vault::RelPath;
use std::time::Instant;

/// One scenario session on the reference stack (also used by the agent driver on throwaway clones).
pub struct RefSession {
    ov: OpenVault,
    journal: Option<Journal>,
    cwd: RelPath,
    note: Option<RelPath>,
    scope: Scope,
    writes: bool,
    lang: Lang,
    now: DateTime<FixedOffset>,
    last_turn: Option<TurnId>,
}

impl RefSession {
    pub fn open(setup: &SessionSetup<'_>) -> Result<RefSession, String> {
        let ov = open_vault(setup)?;
        let journal = Journal::open(&setup.app_support.join("journal"), ov.vault.clone())
            .map_err(|e| format!("journal: {e}"))?;
        Ok(RefSession {
            cwd: rel(setup.cwd)?,
            note: setup.note.map(rel).transpose()?,
            scope: scope(setup)?,
            writes: setup.writes,
            lang: setup.lang,
            now: setup.now,
            journal: Some(journal),
            ov,
            last_turn: None,
        })
    }

    fn server(&self, registry: &ToolRegistry, turn: &TurnId) -> InternalServer {
        let mut b = TurnBinding::new(self.ov.vault.clone(), self.ov.index.clone(), self.now).with_scope(self.scope.clone());
        b.cwd = self.cwd.clone();
        b.current_note = self.note.clone();
        b.journal = self.journal.clone();
        b.permissions = if self.writes { Permissions::Eval } else { Permissions::InApp { writes: false } };
        b.language = language(self.lang);
        b.turn = Some(turn.clone());
        b.session = Some("sage-eval".into());
        InternalServer::new(*registry, b)
    }

    /// Runs the turn's reference plan; returns the trace (answer composed from the real results).
    pub fn run(&mut self, registry: &ToolRegistry, turn: &Turn) -> TurnTrace {
        let t0 = Instant::now();
        let turn_id = TurnId::new();
        let server = self.server(registry, &turn_id);
        let approve = turn.confirm == ConfirmPolicy::Approve;
        let mut trace = TurnTrace { user: turn.user.clone(), ..Default::default() };
        let mut steps = Vec::new();
        for (i, r) in turn.reference.iter().enumerate() {
            let call = ToolCall::new(format!("ref-{i}"), r.tool.clone(), r.args.clone());
            let mut rec = ToolCallRec {
                id: call.id.clone(),
                name: call.name.clone(),
                args: call.args.clone(),
                valid: registry.validate(&call).is_ok(),
                ..Default::default()
            };
            let reply = server.call(&call);
            rec.cached = reply.cached;
            trace.first_event_ms.get_or_insert(t0.elapsed().as_millis() as u64);
            let (outcome, result) = match reply.outcome {
                ToolOutcome::NeedsConfirmation(op) => {
                    rec.needs_confirmation = true;
                    trace.confirms.push(ConfirmRec {
                        id: op.id.clone(),
                        op: r.tool.clone(),
                        paths: op.paths.iter().map(|p| p.as_str().to_string()).collect(),
                        approved: approve,
                        at_ms: t0.elapsed().as_millis() as u64,
                    });
                    if approve {
                        let r2 = server.apply_confirmed(&op);
                        (Some(r2.outcome), r2.result)
                    } else {
                        rec.error = Some("Declined".into());
                        steps.push(Step { tool: r.tool.clone(), result: StepResult::Declined });
                        (None, reply.result)
                    }
                }
                other => (Some(other), reply.result),
            };
            match outcome {
                Some(ToolOutcome::Done { data, change, .. }) => {
                    if let Some(ch) = &change {
                        rec.paths.push(ch.path.as_str().to_string());
                        rec.paths.extend(ch.from.iter().map(|p| p.as_str().to_string()));
                        trace.changes.push(ch.path.as_str().to_string());
                    }
                    if let Some(p) = data.get("path").and_then(serde_json::Value::as_str) {
                        rec.paths.push(p.to_string());
                    }
                    steps.push(Step::done(&r.tool, &result, data, change));
                }
                Some(ToolOutcome::Failed(e)) => {
                    rec.error = Some(tool_error_kind(&e));
                    steps.push(Step { tool: r.tool.clone(), result: StepResult::Failed(e) });
                }
                Some(ToolOutcome::NeedsConfirmation(_)) => {
                    rec.error = Some(error_kind("confirmation loop"));
                }
                None => {}
            }
            finish_rec(&mut rec);
            trace.tool_calls.push(rec);
        }
        trace.answer = compose::answer(self.lang, &steps);
        trace.first_text_ms = Some(t0.elapsed().as_millis() as u64);
        trace.first_event_ms.get_or_insert(t0.elapsed().as_millis() as u64);
        trace.total_ms = t0.elapsed().as_millis() as u64;
        self.last_turn = Some(turn_id);
        trace
    }

    pub fn undo_last(&mut self) -> Result<Vec<String>, String> {
        let (Some(j), Some(t)) = (&self.journal, &self.last_turn) else {
            return Err("nothing to undo".into());
        };
        j.undo_turn(t).map(|ps| ps.iter().map(|p| p.as_str().to_string()).collect()).map_err(|e| e.to_string())
    }
}

pub struct ReferenceDriver {
    spec: &'static EngineSpec,
    registry: ToolRegistry,
    session: Option<RefSession>,
}

impl ReferenceDriver {
    pub fn new(spec: &'static EngineSpec) -> ReferenceDriver {
        ReferenceDriver { spec, registry: ToolRegistry::standard(), session: None }
    }
}

impl Driver for ReferenceDriver {
    fn engine(&self) -> &'static EngineSpec {
        self.spec
    }

    fn start(&mut self, setup: &SessionSetup<'_>) -> Result<(), String> {
        self.session = Some(RefSession::open(setup)?);
        Ok(())
    }

    fn turn(&mut self, turn: &Turn) -> Result<TurnTrace, String> {
        let s = self.session.as_mut().ok_or("no session")?;
        Ok(s.run(&self.registry, turn))
    }

    fn undo_last_turn(&mut self) -> Result<Vec<String>, String> {
        self.session.as_mut().ok_or("no session")?.undo_last()
    }

    fn finish(&mut self) {
        self.session = None;
    }
}

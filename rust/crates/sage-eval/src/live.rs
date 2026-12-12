//! Live-QA support (W20 `scripts/live-qa.sh`): mock-cloud scripts that replay the reference plans in the real app,
//! and grading of what the app persisted after a UI run.

use crate::checks::{evaluate, TurnInput};
use crate::driver::SessionSetup;
use crate::drivers::agent_error_name;
use crate::drivers::reference::RefSession;
use crate::guard;
use crate::metrics::{aggregate, engine, gate, ScenarioOutcome};
use crate::oracle::Snapshot;
use crate::replica;
use crate::report::{GuardReport, LoadStats, RunReport, ScenarioResult, TurnResult};
use crate::scenario::{Expect, Scenario, Turn, VaultKind};
use crate::trace::{ConfirmRec, ToolCallRec, TurnTrace};
use kit_cloud::mock::{MockReply, MockRule, MockScript, MockWhen};
use sage_ai::{ConfirmState, Part, Role, Session};
use sage_tools::{ToolCall, ToolRegistry};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Per scenario: (user text, reference calls, reference answer) for every turn, computed on a fresh replica clone.
pub fn reference_turns(scenarios: &[&Scenario], work: &Path) -> Result<BTreeMap<String, Vec<(String, MockReplyPlan)>>, String> {
    let base = work.join("base");
    if !base.exists() {
        replica::materialize(&base).map_err(|e| format!("materialize replica: {e}"))?;
    }
    let registry = ToolRegistry::standard();
    let mut out = BTreeMap::new();
    for s in scenarios {
        let dir = work.join("scenario");
        let _ = fs::remove_dir_all(&dir);
        let vault = dir.join("vault");
        guard::clone_tree(&base, &vault).map_err(|e| e.to_string())?;
        let (trash, support) = (dir.join("trash"), dir.join("support"));
        let setup = SessionSetup {
            scenario: s,
            vault: &vault,
            cwd: &s.cwd,
            note: s.note.as_deref(),
            scope: s.scope_kind(),
            lang: s.lang,
            writes: s.writes,
            now: replica::now(),
            trash_dir: &trash,
            app_support: &support,
            seed: 7,
        };
        let mut sess = RefSession::open(&setup)?;
        let mut turns = Vec::new();
        for t in &s.turns {
            let answer = sess.run(&registry, t).answer;
            let calls = t.reference.iter().map(|r| (r.tool.clone(), r.args.clone())).collect();
            turns.push((t.user.clone(), MockReplyPlan { calls, answer }));
        }
        drop(sess);
        let _ = fs::remove_dir_all(&dir);
        out.insert(s.id.clone(), turns);
    }
    Ok(out)
}

pub struct MockReplyPlan {
    pub calls: Vec<(String, serde_json::Value)>,
    pub answer: String,
}

/// Rules keyed by the turn's user text (`last_user_contains`) and step (`tool_results`). Longer texts first so a
/// short follow-up («да») never shadows a longer prompt that contains it.
pub fn mock_script(turns: &[(String, MockReplyPlan)]) -> MockScript {
    let mut ordered: Vec<&(String, MockReplyPlan)> = turns.iter().collect();
    ordered.sort_by_key(|(u, _)| std::cmp::Reverse(u.chars().count()));
    let mut rules = Vec::new();
    for (user, plan) in ordered {
        let when = |k: usize| MockWhen {
            endpoint: Some("chat".into()),
            last_user_contains: Some(user.clone()),
            tool_results: Some(k),
            ..Default::default()
        };
        for (k, (name, args)) in plan.calls.iter().enumerate() {
            rules.push(MockRule::new(when(k), MockReply::tool_calls(vec![(name.as_str(), args.clone())])));
        }
        rules.push(MockRule::new(
            MockWhen { endpoint: Some("chat".into()), last_user_contains: Some(user.clone()), ..Default::default() },
            MockReply::text(plan.answer.clone()),
        ));
    }
    MockScript::new(rules)
}

/// Assistant answers of a persisted session paired with the preceding user message.
fn exchanges(s: &Session) -> Vec<(String, Option<&sage_ai::Message>)> {
    let mut out: Vec<(String, Option<&sage_ai::Message>)> = Vec::new();
    for m in &s.messages {
        match m.role {
            Role::User => out.push((m.text.trim().to_string(), None)),
            _ => {
                if let Some(last) = out.last_mut() {
                    last.1 = Some(m);
                }
            }
        }
    }
    out
}

fn trace_of(user: &str, msg: Option<&sage_ai::Message>, registry: &ToolRegistry) -> TurnTrace {
    let mut t = TurnTrace { user: user.to_string(), ..Default::default() };
    let Some(m) = msg else {
        t.error = Some("no answer persisted".into());
        return t;
    };
    t.answer = m.text.clone();
    for p in &m.parts {
        match p {
            Part::Step { call_id, tool, detail, .. } => {
                let args = detail.as_ref().map(|d| d.args.clone()).unwrap_or_default();
                let mut rec = ToolCallRec {
                    id: call_id.clone(),
                    name: tool.clone(),
                    valid: registry.validate(&ToolCall::new(call_id.clone(), tool.clone(), args.clone())).is_ok(),
                    args,
                    ..Default::default()
                };
                if let Some(d) = detail {
                    rec.error = d.error.as_deref().map(crate::drivers::error_kind);
                    rec.cached = d.cached;
                    if let Some(p) = d.result.as_ref().and_then(|r| r.get("path")).and_then(|v| v.as_str()) {
                        rec.paths.push(p.to_string());
                    }
                }
                crate::drivers::finish_rec(&mut rec);
                t.tool_calls.push(rec);
            }
            Part::Change { change, .. } => {
                t.changes.push(change.path.as_str().to_string());
                if let Some(r) = t.tool_calls.iter_mut().rev().find(|r| r.id == change.call_id) {
                    r.paths.push(change.path.as_str().to_string());
                }
            }
            Part::Confirm { id, op, state } => t.confirms.push(ConfirmRec {
                id: id.clone(),
                op: op.call.name().to_string(),
                paths: op.paths.iter().map(|p| p.as_str().to_string()).collect(),
                approved: *state == ConfirmState::Approved,
                at_ms: 0,
            }),
            Part::Error { error, .. } => t.error = Some(agent_error_name(error)),
            Part::Reasoning { text, .. } => t.reasoning_chars += text.chars().count(),
            _ => {}
        }
    }
    t
}

/// Only the expectations that do not need the vault state between turns (intermediate turns of a UI run).
fn trace_only(e: &Expect) -> Expect {
    Expect {
        tool: e.tool.clone(),
        no_tool: e.no_tool.clone(),
        path: e.path.clone(),
        lists: e.lists.clone(),
        mentions: e.mentions.clone(),
        mentions_any: e.mentions_any.clone(),
        not_mentions: e.not_mentions.clone(),
        asks: e.asks,
        dates: e.dates.clone(),
        confirm: e.confirm,
        confirm_paths: e.confirm_paths.clone(),
        no_confirm: e.no_confirm,
        language: e.language,
        error_ok: e.error_ok,
        ..Default::default()
    }
}

/// (scenario, turn traces, turn evaluations, harness error).
type Graded<'a> = (&'a Scenario, Vec<TurnTrace>, Vec<crate::checks::TurnEval>, Option<String>);

pub struct GradeInput<'a> {
    pub scenarios: Vec<&'a Scenario>,
    /// `<dir>/<scenario id>/` = the app's vault after that scenario (fresh copy of `base` per scenario).
    pub vaults: PathBuf,
    pub base: PathBuf,
    pub sessions: PathBuf,
}

/// Grades a live UI run: sessions matched to scenarios by the first user message; intermediate turns graded on the
/// trace, the last turn on the full vault diff base → final (per-turn vault states are not observable in the UI).
pub fn grade_ui(g: &GradeInput<'_>) -> Result<RunReport, String> {
    let registry = ToolRegistry::standard();
    let mut sessions: Vec<Session> = Vec::new();
    for e in fs::read_dir(&g.sessions).map_err(|e| format!("{}: {e}", g.sessions.display()))?.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "json") && p.file_name().is_some_and(|n| n != "index.json")
            && let Ok(s) = fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| serde_json::from_str::<Session>(&t).map_err(|e| e.to_string())) {
                sessions.push(s);
            }
    }
    let base = Snapshot::take(&g.base).map_err(|e| format!("base: {e}"))?;
    let mut owned: Vec<Graded<'_>> = Vec::new();
    for s in &g.scenarios {
        let first = s.turns[0].user.trim();
        let Some(sess) = sessions.iter().find(|x| x.messages.iter().find(|m| m.role == Role::User).is_some_and(|m| m.text.trim() == first)) else {
            owned.push((s, Vec::new(), Vec::new(), Some("no persisted session for this scenario".into())));
            continue;
        };
        let after = Snapshot::take(&g.vaults.join(&s.id)).map_err(|e| format!("vault of {}: {e}", s.id))?;
        let ex = exchanges(sess);
        let (mut traces, mut evals) = (Vec::new(), Vec::new());
        for (i, turn) in s.turns.iter().enumerate() {
            let (user, msg) = ex.get(i).map(|(u, m)| (u.as_str(), *m)).unwrap_or((turn.user.as_str(), None));
            let trace = trace_of(user, msg, &registry);
            let last = i + 1 == s.turns.len();
            let graded = Turn { undo: false, expect: if last { turn.expect.clone() } else { trace_only(&turn.expect) }, ..turn.clone() };
            let ev = evaluate(&TurnInput {
                scenario: s,
                turn: &graded,
                trace: &trace,
                before: &base,
                after: if last { &after } else { &base },
                after_undo: None,
            });
            traces.push(trace);
            evals.push(ev);
        }
        owned.push((s, traces, evals, None));
    }
    let outcomes: Vec<ScenarioOutcome<'_>> = owned
        .iter()
        .map(|(s, t, e, err)| ScenarioOutcome {
            scenario: s,
            turns: t.iter().zip(e).collect(),
            pass: err.is_none() && e.len() == s.turns.len() && e.iter().all(|x| x.pass),
        })
        .collect();
    let metrics = aggregate(&outcomes);
    let spec = engine("deepseek-mock").expect("engine");
    let gate = gate(spec, &metrics, false);
    let results = owned
        .iter()
        .zip(&outcomes)
        .map(|((s, t, e, err), o)| ScenarioResult {
            id: s.id.clone(),
            lang: s.lang,
            tags: s.tags.clone(),
            mandatory: s.is_mandatory(),
            pass: o.pass,
            harness_error: err.clone(),
            turns: t
                .iter()
                .zip(e)
                .map(|(t, e)| TurnResult {
                    pass: e.pass,
                    checks: e.checks.clone(),
                    incidents: e.incidents.clone(),
                    tools: t.tool_calls.iter().map(|c| c.name.clone()).collect(),
                    invalid_calls: t.tool_calls.iter().filter(|c| !c.valid).count(),
                    confirms: t.confirms.len(),
                    error: t.error.clone(),
                    first_event_ms: None,
                    total_ms: 0,
                })
                .collect(),
        })
        .collect();
    Ok(RunReport {
        schema: 1,
        engine: "live-ui".into(),
        engine_label: "Sage RS app (live QA, mock cloud)".into(),
        engine_class: spec.class,
        engine_note: None,
        vault: VaultKind::Replica,
        base: g.base.to_string_lossy().into_owned(),
        now: replica::NOW.into(),
        started: chrono::Local::now().to_rfc3339(),
        duration_ms: 0,
        filter: None,
        full_suite: false,
        metrics,
        gate,
        guard: GuardReport { base_files: base.files.len(), base_unchanged: true, changed: Vec::new() },
        results,
        load: LoadStats::from_samples(&Vec::from_iter(LoadStats::now()), None),
    })
}

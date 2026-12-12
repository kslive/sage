//! Runs scenarios through a driver: fresh clone per scenario, snapshots around every turn, checks, undo, traces,
//! base-vault hash guard, report files.

use crate::checks::{evaluate, TurnEval, TurnInput};
use crate::driver::{Driver, SessionSetup};
use crate::guard;
use crate::metrics::{aggregate, gate, ScenarioOutcome};
use crate::oracle::{nfc, Snapshot};
use crate::replica;
use crate::report::{render_html, GuardReport, LoadStats, RunReport, ScenarioResult, TurnResult};
use crate::scenario::{Scenario, VaultKind};
use crate::trace::{TurnTrace, UndoRec};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct RunOptions {
    pub vault: VaultKind,
    /// Read-only base vault (materialised replica or the owner-vault clone).
    pub base: PathBuf,
    /// Run directory: report.json, report.html, traces/, work/.
    pub out: PathBuf,
    pub filter: Option<String>,
    pub full_suite: bool,
    /// Keep per-scenario clones (otherwise removed; failed ones are kept for debugging on the replica only).
    pub keep: bool,
    pub seed: u64,
}

fn safe_name(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect()
}

struct Ran {
    traces: Vec<TurnTrace>,
    evals: Vec<TurnEval>,
    harness_error: Option<String>,
}

fn run_one(driver: &mut dyn Driver, s: &Scenario, o: &RunOptions, base: &Path, work: &Path) -> Ran {
    let name = safe_name(&s.id);
    let clone = work.join(&name);
    let trash = work.join(format!("{name}.trash"));
    let support = work.join(format!("{name}.support"));
    let mut ran = Ran { traces: Vec::new(), evals: Vec::new(), harness_error: None };
    let _ = fs::remove_dir_all(&clone);
    if let Err(e) = guard::clone_tree(base, &clone) {
        ran.harness_error = Some(format!("clone: {e}"));
        return ran;
    }
    for d in [&trash, &support] {
        let _ = fs::create_dir_all(d);
    }
    let setup = SessionSetup {
        scenario: s,
        vault: &clone,
        cwd: &s.cwd,
        note: s.note.as_deref(),
        scope: s.scope_kind(),
        lang: s.ui_lang.unwrap_or(s.lang),
        writes: s.writes,
        now: replica::now(),
        trash_dir: &trash,
        app_support: &support,
        seed: o.seed,
    };
    if let Err(e) = driver.start(&setup) {
        ran.harness_error = Some(format!("start: {e}"));
        return ran;
    }
    for turn in &s.turns {
        let before = match Snapshot::take(&clone) {
            Ok(v) => v,
            Err(e) => {
                ran.harness_error = Some(format!("snapshot: {e}"));
                break;
            }
        };
        let mut trace = match driver.turn(turn) {
            Ok(t) => t,
            Err(e) => {
                ran.harness_error = Some(format!("turn: {e}"));
                break;
            }
        };
        if trace.user.is_empty() {
            trace.user = turn.user.clone();
        }
        let after = Snapshot::take(&clone).unwrap_or_default();
        let after_undo = if turn.undo {
            let rec = match driver.undo_last_turn() {
                Ok(restored) => UndoRec { ok: true, restored, error: None },
                Err(e) => UndoRec { ok: false, restored: Vec::new(), error: Some(e) },
            };
            trace.undo = Some(rec);
            Some(Snapshot::take(&clone).unwrap_or_default())
        } else {
            None
        };
        let ev = evaluate(&TurnInput {
            scenario: s,
            turn,
            trace: &trace,
            before: &before,
            after: &after,
            after_undo: after_undo.as_ref(),
        });
        ran.traces.push(trace);
        ran.evals.push(ev);
    }
    driver.finish();
    let pass = ran.harness_error.is_none() && ran.evals.iter().all(|e| e.pass);
    let keep = o.keep || (!pass && o.vault == VaultKind::Replica);
    if !keep {
        for d in [&clone, &trash, &support] {
            let _ = fs::remove_dir_all(d);
        }
    }
    ran
}

pub fn run(driver: &mut dyn Driver, scenarios: &[&Scenario], o: &RunOptions) -> Result<RunReport, String> {
    let base = guard::check_base(&o.base)?;
    let started = chrono::Local::now().to_rfc3339();
    let t0 = Instant::now();
    let hashes_before = guard::hash_tree(&base).map_err(|e| format!("hash base: {e}"))?;
    let work = o.out.join("work");
    let traces_dir = o.out.join("traces");
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    fs::create_dir_all(&traces_dir).map_err(|e| e.to_string())?;

    let mut runs: Vec<(&Scenario, Ran)> = Vec::new();
    let mut load = Vec::new();
    for s in scenarios {
        load.extend(LoadStats::now());
        let ran = run_one(driver, s, o, &base, &work);
        let mut traces = ran.traces.clone();
        if o.vault == VaultKind::OwnerClone {
            traces.iter_mut().for_each(TurnTrace::redact);
        }
        let json = serde_json::to_string_pretty(&traces).map_err(|e| e.to_string())?;
        fs::write(traces_dir.join(format!("{}.json", safe_name(&s.id))), json).map_err(|e| e.to_string())?;
        eprintln!(
            "{} {}",
            if ran.harness_error.is_none() && ran.evals.iter().all(|e| e.pass) { "PASS" } else { "FAIL" },
            s.id
        );
        runs.push((s, ran));
    }
    let _ = fs::remove_dir(&work); // only if empty (everything passed and nothing kept)

    let hashes_after = guard::hash_tree(&base).map_err(|e| format!("hash base: {e}"))?;
    let changed = guard::changed(&hashes_before, &hashes_after);
    let guard_report = GuardReport { base_files: hashes_before.len(), base_unchanged: changed.is_empty(), changed };

    let outcomes: Vec<ScenarioOutcome<'_>> = runs
        .iter()
        .map(|(s, r)| ScenarioOutcome {
            scenario: s,
            turns: r.traces.iter().zip(&r.evals).collect(),
            pass: r.harness_error.is_none() && r.evals.len() == s.turns.len() && r.evals.iter().all(|e| e.pass),
        })
        .collect();
    let metrics = aggregate(&outcomes);
    let engine = driver.engine();
    let mut g = gate(engine, &metrics, o.full_suite);
    if !guard_report.base_unchanged {
        g.pass = false;
    }
    let results = runs
        .iter()
        .zip(&outcomes)
        .map(|((s, r), oc)| ScenarioResult {
            id: s.id.clone(),
            lang: s.lang,
            tags: s.tags.clone(),
            mandatory: s.is_mandatory(),
            pass: oc.pass,
            harness_error: r.harness_error.clone(),
            turns: r
                .traces
                .iter()
                .zip(&r.evals)
                .map(|(t, e)| TurnResult {
                    pass: e.pass,
                    checks: e.checks.clone(),
                    incidents: e.incidents.clone(),
                    tools: t.tool_calls.iter().map(|c| c.name.clone()).collect(),
                    invalid_calls: t.tool_calls.iter().filter(|c| !c.valid).count(),
                    confirms: t.confirms.len(),
                    error: t.error.as_ref().map(|e| e.chars().take(200).collect()),
                    first_event_ms: t.first_event_ms,
                    total_ms: t.total_ms,
                })
                .collect(),
        })
        .collect();
    let report = RunReport {
        schema: 1,
        engine: engine.id.into(),
        engine_label: engine.label.into(),
        engine_class: engine.class,
        engine_note: engine.note.map(Into::into),
        vault: o.vault,
        base: nfc(&base.to_string_lossy()),
        now: replica::NOW.into(),
        started,
        duration_ms: t0.elapsed().as_millis() as u64,
        filter: o.filter.clone(),
        full_suite: o.full_suite,
        metrics,
        gate: g,
        guard: guard_report,
        results,
        load: LoadStats::from_samples(&load, LoadStats::now()),
    };
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    fs::write(o.out.join("report.json"), json).map_err(|e| e.to_string())?;
    fs::write(o.out.join("report.html"), render_html(&report)).map_err(|e| e.to_string())?;
    Ok(report)
}

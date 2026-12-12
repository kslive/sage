//! `sage-eval` CLI. Usage:
//!   sage-eval run --engine <id> [--vault replica|owner-clone] [--scenarios <tag|id|prefix*>[,…]] [--lang ru|en]
//!                 [--out <dir>] [--keep] [--seed <n>]
//!   sage-eval validate [--vault replica|owner-clone]
//!   sage-eval report --matrix <report.json>… --out <matrix.html>
//!   sage-eval engines
//!   sage-eval gen-replica [--out <dir>] [--git] [--check]
//!   sage-eval shape --from <vault> [--out <file>]      (reads folder/file NAMES only)

use sage_eval::scenario::{self, Lang, VaultKind};
use sage_eval::{guard, metrics, oracle, replica, report, shape, validate};
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("sage-eval: {e}");
            ExitCode::from(2)
        }
    }
}

fn opt<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn vault_kind(args: &[String]) -> Result<VaultKind, String> {
    match opt(args, "--vault").unwrap_or("replica") {
        "replica" => Ok(VaultKind::Replica),
        "owner-clone" => Ok(VaultKind::OwnerClone),
        v => Err(format!("unknown --vault {v} (replica|owner-clone)")),
    }
}

fn lang(args: &[String]) -> Result<Option<Lang>, String> {
    match opt(args, "--lang") {
        None => Ok(None),
        Some("ru") => Ok(Some(Lang::Ru)),
        Some("en") => Ok(Some(Lang::En)),
        Some(l) => Err(format!("unknown --lang {l}")),
    }
}

fn s<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn run(args: &[String]) -> Result<ExitCode, String> {
    match args.first().map(String::as_str) {
        Some("shape") => {
            let from = opt(args, "--from").ok_or("shape --from <vault> [--out <file>]")?;
            let out = opt(args, "--out").map(PathBuf::from).unwrap_or_else(replica::default_shape_path);
            let sh = shape::extract(&PathBuf::from(from)).map_err(s)?;
            std::fs::write(&out, sh.to_json()).map_err(s)?;
            println!("shape: {} notes, {} folders → {}", sh.source.notes, sh.source.folders, out.display());
            Ok(ExitCode::SUCCESS)
        }
        Some("gen-replica") => {
            let sh = shape::Shape::load(&replica::default_shape_path()).map_err(s)?;
            let r = replica::build(&sh);
            let dest = opt(args, "--out").map(PathBuf::from).unwrap_or_else(replica::fixture_dir);
            if flag(args, "--check") {
                let problems = replica::verify(&r, &dest);
                for p in problems.iter().take(20) {
                    eprintln!("{p}");
                }
                println!("replica check: {} problem(s) in {}", problems.len(), dest.display());
                return Ok(if problems.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE });
            }
            replica::write(&r, &dest, replica::WriteOpts { mtimes: true, git: flag(args, "--git") }).map_err(s)?;
            if opt(args, "--out").is_none() {
                let m = replica::manifest(&r, &sh);
                std::fs::write(replica::manifest_path(), serde_json::to_string_pretty(&m).map_err(s)? + "\n").map_err(s)?;
            }
            println!("replica: {} notes, {} folders → {}", r.notes.len(), r.folders.len(), dest.display());
            Ok(ExitCode::SUCCESS)
        }
        Some("validate") => {
            let kind = vault_kind(args)?;
            let all = scenario::load_dir(&scenario::scenarios_dir()).map_err(s)?;
            let base = match kind {
                VaultKind::Replica => replica::fixture_dir(),
                VaultKind::OwnerClone => guard::owner_clone_dir(),
            };
            let snap = oracle::Snapshot::take(&base).map_err(|e| format!("{}: {e}", base.display()))?;
            let issues = validate::validate(&all, kind, &snap);
            let cov = validate::coverage(&all, kind);
            for i in &issues {
                println!("{}: {}", i.scenario, i.problem);
            }
            for c in &cov {
                println!("coverage: {c}");
            }
            let on: Vec<_> = all.iter().filter(|x| x.vaults.contains(&kind)).collect();
            let ru = on.iter().filter(|x| x.lang == Lang::Ru).count();
            let mand = on.iter().filter(|x| x.is_mandatory()).count();
            let writes = on.iter().filter(|x| x.is_write()).count();
            println!(
                "{kind:?}: {} scenarios ({ru} ru, {} en; {mand} mandatory; {writes} write), {} issue(s), {} coverage problem(s)",
                on.len(),
                on.len() - ru,
                issues.len(),
                cov.len()
            );
            Ok(if issues.is_empty() && cov.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE })
        }
        Some("engines") => {
            for e in metrics::ENGINES {
                println!(
                    "{:<14} {:<32} {:?}  task success ≥ {:.0} %{}",
                    e.id,
                    e.label,
                    e.class,
                    e.task_success_min * 100.0,
                    e.note.map(|n| format!("  ({n})")).unwrap_or_default()
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Some("report") => {
            let out = opt(args, "--out").ok_or("report --matrix <report.json>… --out <file.html>")?;
            let files: Vec<&String> = args
                .iter()
                .skip_while(|a| *a != "--matrix")
                .skip(1)
                .take_while(|a| !a.starts_with("--"))
                .collect();
            let mut reports = Vec::new();
            for f in files {
                let text = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
                reports.push(serde_json::from_str::<report::RunReport>(&text).map_err(|e| format!("{f}: {e}"))?);
            }
            std::fs::write(out, report::render_matrix(&reports)).map_err(s)?;
            println!("matrix: {} engine run(s) → {out}", reports.len());
            Ok(ExitCode::SUCCESS)
        }
        Some("run") => run_cmd(args),
        Some("mock-script") => mock_script_cmd(args),
        Some("grade-ui") => grade_ui_cmd(args),
        _ => Err("usage: sage-eval <run|validate|report|engines|gen-replica|shape> … (see src/main.rs)".into()),
    }
}

#[cfg(feature = "runtime")]
fn run_cmd(args: &[String]) -> Result<ExitCode, String> {
    use sage_eval::runner::{self, RunOptions};
    let engine = opt(args, "--engine").ok_or("run --engine <id> (see `sage-eval engines`)")?;
    let spec = metrics::engine(engine).ok_or_else(|| format!("unknown engine {engine}"))?;
    let kind = vault_kind(args)?;
    let filter = opt(args, "--scenarios").map(String::from);
    let lang = lang(args)?;
    let seed = opt(args, "--seed").map_or(Ok(7), str::parse::<u64>).map_err(s)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let out = opt(args, "--out")
        .map(PathBuf::from)
        .unwrap_or_else(|| guard::lab_dir().join("runs").join(format!("{stamp}-{engine}-{kind:?}").to_lowercase()));
    std::fs::create_dir_all(&out).map_err(s)?;
    let base = match kind {
        VaultKind::Replica => {
            let b = out.join("base");
            if !b.exists() {
                replica::materialize(&b).map_err(|e| format!("materialize replica: {e}"))?;
            }
            b
        }
        VaultKind::OwnerClone => guard::owner_clone_dir(),
    };
    let all = scenario::load_dir(&scenario::scenarios_dir()).map_err(s)?;
    let selected = scenario::select(&all, filter.as_deref(), kind, lang);
    if selected.is_empty() {
        return Err("no scenarios selected".into());
    }
    let mut driver = sage_eval::drivers::make(spec)?;
    let opts = RunOptions {
        vault: kind,
        base,
        out: out.clone(),
        full_suite: filter.is_none() && lang.is_none(),
        filter,
        keep: flag(args, "--keep"),
        seed,
    };
    let rep = runner::run(driver.as_mut(), &selected, &opts)?;
    let m = &rep.metrics;
    println!(
        "{} on {:?}: {}/{} scenarios, mandatory {}/{}, gate {} → {}",
        spec.id,
        kind,
        m.passed,
        m.scenarios,
        m.mandatory_passed,
        m.mandatory,
        if rep.gate.pass { "PASS" } else { "FAIL" },
        out.join("report.html").display()
    );
    Ok(if rep.gate.pass { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

#[cfg(feature = "runtime")]
fn mock_script_cmd(args: &[String]) -> Result<ExitCode, String> {
    use sage_eval::live;
    let out = opt(args, "--out").ok_or("mock-script --scenarios <filter> [--lang ru|en] --out <rules.json> [--per-scenario-dir <dir>]")?;
    let all = scenario::load_dir(&scenario::scenarios_dir()).map_err(s)?;
    let selected = scenario::select(&all, opt(args, "--scenarios"), VaultKind::Replica, lang(args)?);
    if selected.is_empty() {
        return Err("no scenarios selected".into());
    }
    let work = guard::lab_dir().join("mock-script");
    let per = live::reference_turns(&selected, &work)?;
    let all_turns: Vec<_> = per.values().flatten().map(|(u, p)| (u.clone(), live::MockReplyPlan { calls: p.calls.clone(), answer: p.answer.clone() })).collect();
    std::fs::write(out, serde_json::to_string_pretty(&live::mock_script(&all_turns)).map_err(s)?).map_err(s)?;
    if let Some(dir) = opt(args, "--per-scenario-dir") {
        std::fs::create_dir_all(dir).map_err(s)?;
        for (id, turns) in &per {
            let json = serde_json::to_string_pretty(&live::mock_script(turns)).map_err(s)?;
            std::fs::write(PathBuf::from(dir).join(format!("{id}.json")), json).map_err(s)?;
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    println!("mock script: {} scenario(s), {} turn(s) → {out}", per.len(), all_turns.len());
    Ok(ExitCode::SUCCESS)
}

#[cfg(feature = "runtime")]
fn grade_ui_cmd(args: &[String]) -> Result<ExitCode, String> {
    use sage_eval::live::{grade_ui, GradeInput};
    let usage = "grade-ui --vaults <dir with one post-run vault per scenario id> --base <pristine replica> --sessions <chats dir> --scenarios <filter> --out <report.json>";
    let out = PathBuf::from(opt(args, "--out").ok_or(usage)?);
    let all = scenario::load_dir(&scenario::scenarios_dir()).map_err(s)?;
    let scenarios = scenario::select(&all, opt(args, "--scenarios"), VaultKind::Replica, lang(args)?);
    let g = GradeInput {
        scenarios,
        vaults: PathBuf::from(opt(args, "--vaults").or(opt(args, "--vault")).ok_or(usage)?),
        base: PathBuf::from(opt(args, "--base").ok_or(usage)?),
        sessions: PathBuf::from(opt(args, "--sessions").ok_or(usage)?),
    };
    let rep = grade_ui(&g)?;
    std::fs::write(&out, serde_json::to_string_pretty(&rep).map_err(s)?).map_err(s)?;
    std::fs::write(out.with_extension("html"), report::render_html(&rep)).map_err(s)?;
    let mandatory_failed = rep.results.iter().filter(|r| r.mandatory && !r.pass).count();
    println!(
        "live UI: {}/{} scenarios, mandatory failed {mandatory_failed} → {}",
        rep.metrics.passed,
        rep.metrics.scenarios,
        out.display()
    );
    Ok(if mandatory_failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

#[cfg(not(feature = "runtime"))]
fn run_cmd(_: &[String]) -> Result<ExitCode, String> {
    let _ = lang;
    Err("built without the `runtime` feature (sage-tools + sage-ai drivers)".into())
}

#[cfg(not(feature = "runtime"))]
fn mock_script_cmd(a: &[String]) -> Result<ExitCode, String> {
    run_cmd(a)
}

#[cfg(not(feature = "runtime"))]
fn grade_ui_cmd(a: &[String]) -> Result<ExitCode, String> {
    run_cmd(a)
}

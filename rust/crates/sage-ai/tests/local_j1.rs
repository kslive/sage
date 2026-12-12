//! J1 gate, local half: the mandatory scenarios (WORK.md W09) headless on a resident Qwen3.5 4B through
//! the real loop + internal MCP tool layer, on an APFS clone of the structural replica (synthetic text).
//! Run: `SAGE_LOCAL_MODEL_DIR=<snapshot> cargo test --release -p sage-ai --features local --test local_j1 -- --ignored --nocapture`
#![cfg(feature = "local")]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::DateTime;
use kit_llm::{HostConfig, ModelHost};
use sage_ai::provider::local::LocalProvider;
use sage_ai::{Agent, AgentConfig, AgentEvent, StaticProviders, TurnOutcome, UserInput, WorkspaceState};
use sage_core::chat_model::ChatContext;
use sage_core::localization::AppLanguage;
use sage_tools::{Scope, SortOrder, ToolRegistry};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TrashPolicy, Vault, VaultOptions};

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    vault: Vault,
    index: SearchIndex,
    agent: Agent,
}

fn setup(model_dir: &Path) -> Env {
    sage_core::test_support::install_identity();
    let dir = tempfile::tempdir().unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/structural-replica");
    let root = dir.path().join("vault");
    // APFS clone: write scenarios never touch the committed fixture.
    let st = std::process::Command::new("cp").args(["-c", "-R"]).arg(&src).arg(&root).status().unwrap();
    assert!(st.success());
    let vault = Vault::open_with(&root, VaultOptions { watch: false, trash: TrashPolicy::Dir(dir.path().join("trash")) }).unwrap();
    assert!(vault.wait_ready(Duration::from_secs(20)));
    let index = SearchIndex::new(&vault);
    assert!(index.wait_ready(Duration::from_secs(30)));
    let spec = sage_ai::models::catalog::spec("qwen3.5-4b").unwrap();
    let host = ModelHost::new(HostConfig { idle_unload: None, ..Default::default() });
    let provider = Arc::new(LocalProvider::new(host, spec, model_dir.to_path_buf()));
    let mut cfg = AgentConfig::new(&dir.path().join("support"));
    cfg.seed = Some(7);
    let agent = Agent::new(cfg, ToolRegistry::standard(), StaticProviders::new(provider));
    let root = vault.root().to_path_buf();
    Env { _dir: dir, root, vault, index, agent }
}

impl Env {
    fn ws(&self, cwd: &str) -> WorkspaceState {
        let cwd = RelPath::new(cwd).unwrap();
        WorkspaceState {
            vault: self.vault.clone(),
            index: self.index.clone(),
            scope: if cwd.as_str().is_empty() { Scope::Vault } else { Scope::Folder(cwd.clone()) },
            cwd,
            current_note: None,
            selection: None,
            language: AppLanguage::Ru,
            sidebar_sort: SortOrder::Name,
            now: Some(DateTime::parse_from_rfc3339("2026-12-12T10:00:00+03:00").unwrap()),
            writes_enabled: true,
            git_commit: false,
        }
    }
}

struct Run {
    out: TurnOutcome,
    events: Vec<AgentEvent>,
    secs: f32,
}

fn ask(e: &Env, s: sage_ai::SessionId, text: &str, cwd: &str, approve: bool) -> Run {
    let ev = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ev2 = ev.clone();
    let t = Instant::now();
    let out = e.agent.run_turn_blocking(s, UserInput::text(text), e.ws(cwd), approve, Arc::new(move |x| ev2.lock().unwrap().push(x)));
    let events = ev.lock().unwrap().clone();
    Run { out, events, secs: t.elapsed().as_secs_f32() }
}

fn report(name: &str, r: &Run, ok: bool, results: &mut Vec<(String, bool)>) {
    let calls: Vec<String> = r
        .events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::ToolStarted { tool, args, prerun, .. } => Some(format!("{}{tool}({args})", if *prerun { "pre:" } else { "" })),
            _ => None,
        })
        .collect();
    let leak = sage_ai::sanitize::has_protocol_markup(&r.out.message.text);
    eprintln!(
        "[{}] {name} — {:.1}s, err={:?}, calls={calls:?}, leak={leak}\n    answer: {}",
        if ok && !leak { "PASS" } else { "FAIL" },
        r.secs,
        r.out.error,
        r.out.message.text.chars().take(240).collect::<String>().replace('\n', " ⏎ ")
    );
    results.push((name.to_string(), ok && !leak && r.out.error.is_none()));
}

fn mentions(text: &str, names: &[&str]) -> usize {
    names.iter().filter(|n| text.contains(*n)).count()
}

#[test]
#[ignore = "needs a Qwen3.5 4B MLX snapshot in SAGE_LOCAL_MODEL_DIR and Metal (runs ~1-3 min)"]
fn j1_mandatory_scenarios_qwen35_4b() {
    let Ok(dir) = std::env::var("SAGE_LOCAL_MODEL_DIR") else { return };
    let e = setup(Path::new(&dir));
    let mut results = Vec::new();
    let new = |e: &Env| e.agent.sessions().create(&e.root, ChatContext::Vault);

    // 1. «что лежит в папке Work/W/Meetings»: ≥ 2 real direct children (277 entries; the model picks
    //    which to name), nothing from Work/U.
    let r = ask(&e, new(&e), "что лежит в папке Work/W/Meetings", "", true);
    let children: Vec<String> = std::fs::read_dir(e.root.join("Work/W/Meetings"))
        .unwrap()
        .flatten()
        .map(|x| x.file_name().to_string_lossy().trim_end_matches(".md").to_string())
        .collect();
    let named = children.iter().filter(|c| r.out.message.text.contains(c.as_str())).count();
    let ok = named >= 2 && !r.out.message.text.contains("Work/U/Meetings");
    report("folder listing Work/W/Meetings", &r, ok, &mut results);

    // 2. «что в подпапке …» relative to the current scope.
    let r = ask(&e, new(&e), "что в подпапке 11.12.2026?", "Work/W/Meetings", true);
    let yesterday = ["Итоги", "Онбординг", "Поддержка", "Профиль", "Релиз партнёры"];
    report("subfolder relative to scope", &r, mentions(&r.out.message.text, &yesterday) >= 2, &mut results);

    // 3. «где я?» / «что в этой папке?»
    let r = ask(&e, new(&e), "где я?", "Work/W/Meetings", true);
    report("where am I", &r, r.out.message.text.contains("Meetings"), &mut results);

    // 4. «найди заметки про X за октябрь»
    let r = ask(&e, new(&e), "найди заметки про Атлас за октябрь", "", true);
    let oct = ["Infra Retro", "Kickoff-Analytics-Plan", "Итоги ретро квартал", "План обучение"];
    report("search topic + month", &r, mentions(&r.out.message.text, &oct) >= 1, &mut results);

    // 5. «какие встречи были вчера в Meetings» (cwd Work/W).
    let r = ask(&e, new(&e), "какие встречи были вчера в Meetings", "Work/W", true);
    report("meetings yesterday", &r, mentions(&r.out.message.text, &yesterday) >= 2, &mut results);

    // 6. create.
    let r = ask(&e, new(&e), "создай заметку «Итоги недели» в этой папке с текстом «Синтетический итог»", "Work/W", true);
    report("create note", &r, e.root.join("Work/W/Итоги недели.md").exists(), &mut results);

    // 7. rename (then 8. move) in one chat — follow-ups.
    let s = new(&e);
    let r = ask(&e, s, "переименуй заметку «Релиз партнёры» в «Релиз партнёры v2»", "Work/W/Meetings/11.12.2026", true);
    report("rename note", &r, e.root.join("Work/W/Meetings/11.12.2026/Релиз партнёры v2.md").exists(), &mut results);
    let r = ask(&e, s, "перенеси её в папку Work/W", "Work/W/Meetings/11.12.2026", true);
    report("move note (follow-up «её»)", &r, e.root.join("Work/W/Релиз партнёры v2.md").exists(), &mut results);

    // 9. edit one line in a long note; tail intact.
    let long = e.root.join("Work/W/Technostream/Комитет.md");
    let before = std::fs::read_to_string(&long).unwrap();
    let line = before.lines().filter(|l| l.trim().len() > 30).nth(10).unwrap().trim().to_string();
    let tail: String = before.chars().rev().take(500).collect::<String>().chars().rev().collect();
    let r = ask(&e, new(&e), &format!("в заметке Work/W/Technostream/Комитет.md замени строку «{line}» на «ИЗМЕНЕНО АГЕНТОМ»"), "", true);
    let after = std::fs::read_to_string(&long).unwrap();
    report("edit line in long note (tail intact)", &r, after.contains("ИЗМЕНЕНО АГЕНТОМ") && after.ends_with(&tail), &mut results);

    // 10. delete → confirmation, nothing deleted on decline.
    let r = ask(&e, new(&e), "удали заметку «Итоги недели» в папке Work/W", "Work/W", false);
    let asked = r.events.iter().any(|x| matches!(x, AgentEvent::ConfirmRequired { .. }));
    report("delete asks confirmation, decline keeps file", &r, asked && e.root.join("Work/W/Итоги недели.md").exists(), &mut results);

    let failed: Vec<_> = results.iter().filter(|(_, ok)| !ok).map(|(n, _)| n.clone()).collect();
    eprintln!("J1 local Qwen3.5 4B: {}/{} passed", results.len() - failed.len(), results.len());
    assert!(failed.is_empty(), "failed: {failed:?}");
}

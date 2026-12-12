//! Shared harness: a temp vault (synthetic notes), the real `sage-tools` registry + internal MCP server,
//! a temp app-support dir (chats + journal), and an event recorder.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use sage_ai::{Agent, AgentConfig, AgentEvent, EventSink, Provider, SessionId, StaticProviders, WorkspaceState};
use sage_core::chat_model::ChatContext;
use sage_core::localization::AppLanguage;
use sage_tools::{Scope, SortOrder, ToolRegistry};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TrashPolicy, Vault, VaultOptions};

/// 20k+ chars; the tail line must survive any edit.
pub fn long_note() -> String {
    let mut s = String::from("# Комитет\n\n");
    for i in 0..400 {
        s.push_str(&format!("Строка {i}: обсуждение пункта повестки, синтетический текст.\n"));
    }
    s.push_str("ХВОСТ-ЗАМЕТКИ-НЕ-ТРОГАТЬ\n");
    s
}

pub fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// Mirrors the owner's pain points: two `Meetings` folders, date-named notes, a long note.
pub fn make_vault(root: &Path) {
    write(root, "Inbox.md", "# Inbox\n\n- молоко\n- хлеб\n");
    write(root, "Work/W/Meetings/11.12.2026/Синк.md", "---\ndate: 2026-12-11\n---\n# Синк\nОбсудили бюджет.\n");
    write(root, "Work/W/Meetings/11.12.2026/Ретро.md", "# Ретро\nЧто улучшить.\n");
    write(root, "Work/W/Meetings/10.12.2026/План.md", "# План\nПлан на неделю.\n");
    write(root, "Work/W/Meetings/Заметки.md", "# Заметки\n");
    write(root, "Work/U/Meetings/11.12.2026/Стендап.md", "# Стендап\n");
    write(root, "Work/W/Technostream/Комитет.md", &long_note());
    write(root, "Projects/Archive/Old.md", "# Old\n");
    write(root, "Projects/Ideas.md", "# Ideas\n#idea бюджет\n");
}

pub struct Env {
    pub dir: tempfile::TempDir,
    pub root: PathBuf,
    pub vault: Vault,
    pub index: SearchIndex,
    pub agent: Agent,
    pub providers: Arc<StaticProviders>,
}

pub fn now() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339("2026-12-12T10:00:00+03:00").unwrap()
}

pub fn env_with(provider: Arc<dyn Provider>, local: Option<Arc<dyn Provider>>, tweak: impl FnOnce(&mut AgentConfig)) -> Env {
    sage_core::test_support::install_identity();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vault");
    std::fs::create_dir_all(&root).unwrap();
    make_vault(&root);
    let vault = Vault::open_with(&root, VaultOptions { watch: false, trash: TrashPolicy::Dir(dir.path().join("trash")) }).unwrap();
    assert!(vault.wait_ready(Duration::from_secs(10)));
    let index = SearchIndex::new(&vault);
    assert!(index.wait_ready(Duration::from_secs(10)));
    let mut cfg = AgentConfig::new(&dir.path().join("support"));
    tweak(&mut cfg);
    let providers = match local {
        Some(l) => StaticProviders::with_local(provider, l),
        None => StaticProviders::new(provider),
    };
    let agent = Agent::new(cfg, ToolRegistry::standard(), providers.clone());
    let root = vault.root().to_path_buf();
    Env { dir, root, vault, index, agent, providers }
}

pub fn env(provider: Arc<dyn Provider>) -> Env {
    env_with(provider, None, |_| {})
}

impl Env {
    pub fn ws(&self) -> WorkspaceState {
        WorkspaceState {
            vault: self.vault.clone(),
            index: self.index.clone(),
            cwd: RelPath::root(),
            current_note: None,
            selection: None,
            scope: Scope::Vault,
            language: AppLanguage::Ru,
            sidebar_sort: SortOrder::Name,
            now: Some(now()),
            writes_enabled: true,
            git_commit: false,
        }
    }

    pub fn ws_in(&self, cwd: &str) -> WorkspaceState {
        WorkspaceState { cwd: RelPath::new(cwd).unwrap(), scope: Scope::Folder(RelPath::new(cwd).unwrap()), ..self.ws() }
    }

    pub fn session(&self) -> SessionId {
        self.agent.sessions().create(&self.root, ChatContext::Vault)
    }

    pub fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.root.join(rel)).unwrap()
    }
}

/// Records every event; `sink()` feeds the agent.
#[derive(Clone, Default)]
pub struct Recorder(pub Arc<Mutex<Vec<AgentEvent>>>);

impl Recorder {
    pub fn sink(&self) -> EventSink {
        let r = self.0.clone();
        Arc::new(move |e| r.lock().unwrap().push(e))
    }
    pub fn events(&self) -> Vec<AgentEvent> {
        self.0.lock().unwrap().clone()
    }
    pub fn text(&self) -> String {
        self.events()
            .iter()
            .filter_map(|e| if let AgentEvent::TextDelta(t) = e { Some(t.as_str()) } else { None })
            .collect()
    }
    pub fn tool_finished(&self) -> Vec<AgentEvent> {
        self.events().into_iter().filter(|e| matches!(e, AgentEvent::ToolFinished { .. })).collect()
    }
}

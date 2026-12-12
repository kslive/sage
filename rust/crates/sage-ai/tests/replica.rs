//! Read-only scenarios on the eval structural replica (1494 notes / 162 folders, owner's tree shape,
//! synthetic text): the small-model path (pre-routing + workspace block) gives the model exactly the
//! right data for the owner's pain-point questions. Writes are disabled; the fixture is never modified.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::DateTime;
use sage_ai::{Agent, AgentConfig, FakeProvider, FakeStep, MsgRole, ProviderRequest, StaticProviders, UserInput, WorkspaceState};
use sage_core::chat_model::ChatContext;
use sage_core::localization::AppLanguage;
use sage_tools::{Scope, SortOrder, ToolRegistry};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TrashPolicy, Vault, VaultOptions};

struct Replica {
    _dir: tempfile::TempDir,
    vault: Vault,
    index: SearchIndex,
    agent: Agent,
    provider: Arc<FakeProvider>,
}

fn replica() -> Option<Replica> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/structural-replica");
    if !root.join("Work/W/Meetings").is_dir() {
        eprintln!("structural replica not present; skipped");
        return None;
    }
    sage_core::test_support::install_identity();
    let dir = tempfile::tempdir().unwrap();
    let vault = Vault::open_with(&root, VaultOptions { watch: false, trash: TrashPolicy::Dir(dir.path().join("trash")) }).unwrap();
    assert!(vault.wait_ready(Duration::from_secs(20)));
    let index = SearchIndex::new(&vault);
    assert!(index.wait_ready(Duration::from_secs(30)));
    // The model echoes nothing useful; tests inspect what it was given.
    let provider = Arc::new(FakeProvider::from_fn(FakeProvider::engine_ref(sage_ai::AiEngine::Local), FakeProvider::local_caps(), |_, _| {
        FakeStep::text("ok")
    }));
    let agent = Agent::new(AgentConfig::new(&dir.path().join("support")), ToolRegistry::standard(), StaticProviders::new(provider.clone()));
    Some(Replica { _dir: dir, vault, index, agent, provider })
}

impl Replica {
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
            writes_enabled: false,
            git_commit: false,
        }
    }

    /// Literal navigation returns *the same* tool exchange, persisted for subsequent turns.
    fn lookup(&self, text: &str, cwd: &str) -> sage_ai::Message {
        let s = self.agent.sessions().create(self.vault.root(), ChatContext::Vault);
        let before = self.provider.requests().len();
        let out = self.agent.send(s, UserInput::text(text), self.ws(cwd), Arc::new(|_| {})).wait();
        assert_eq!(out.error, None);
        assert_eq!(self.provider.requests().len(), before);
        out.message
    }

    fn ask(&self, text: &str, cwd: &str) -> ProviderRequest {
        let s = self.agent.sessions().create(self.vault.root(), ChatContext::Vault);
        let before = self.provider.requests().len();
        let out = self.agent.send(s, UserInput::text(text), self.ws(cwd), Arc::new(|_| {})).wait();
        assert_eq!(out.error, None);
        self.provider.requests()[before].clone()
    }
}

fn prerun_result(req: &ProviderRequest) -> (String, String) {
    let call = req.messages.iter().rev().find(|m| !m.tool_calls.is_empty() && !m.tool_calls[0].id.starts_with("example")).unwrap();
    let result = req.messages.last().unwrap();
    assert_eq!(result.role, MsgRole::Tool);
    (call.tool_calls[0].name.clone(), result.content.clone())
}

#[test]
fn replica_folder_listing_yesterday_ambiguity_where_am_i() {
    let Some(r) = replica() else { return };

    // «что лежит в папке Work/W/Meetings»: the real direct children, not Work/U.
    let m = r.lookup("что лежит в папке Work/W/Meetings", "");
    assert!(m.text.contains("Work/W/Meetings/01.09.2026/") && m.text.contains("267"));
    assert_eq!(m.wire[0].tool_calls[0].name, "list");
    let req = r.ask("что лежит в папке Work/W/Meetings? Сравни", "");
    let (name, text) = prerun_result(&req);
    assert_eq!(name, "list");
    assert!(text.contains("Work/W/Meetings/01.09.2026/"), "{text}");
    assert!(text.contains("offset=10"), "routed listing of a large folder is paged at 10: {text}");
    assert!(!text.contains("Work/U/Meetings"), "{text}");
    // Workspace block within the small-model budget (system prompt + block).
    let sys = &req.messages[0].content;
    assert!(sys.contains("<workspace") || sys.contains("workspace"));
    let block_tokens = sage_ai::tokens::estimate(sys);
    assert!(block_tokens <= 600 + 1500 + 100, "system {block_tokens} tokens");

    // «какие встречи были вчера в Meetings» from cwd Work/W → Work/W/Meetings/11.12.2026 (5 notes).
    let m = r.lookup("какие встречи были вчера в Meetings", "Work/W");
    assert!(m.text.matches("](Work/W/Meetings/11.12.2026/").count() >= 5);
    let req = r.ask("какие встречи были вчера в Meetings? Сравни", "Work/W");
    let (name, text) = prerun_result(&req);
    assert_eq!(name, "find_by_date");
    let hits = text.matches("Work/W/Meetings/11.12.2026/").count();
    assert!(hits >= 5, "{text}");
    assert!(!text.contains("Work/U/Meetings"), "{text}");

    // Same question from the vault root → ambiguity with both candidates, never a silent pick.
    let m = r.lookup("какие встречи были вчера в Meetings", "");
    let text = m.text;
    assert!(text.contains('?'));
    assert!(text.contains("Work/W/Meetings") && text.contains("Work/U/Meetings"), "{text}");

    // «где я?» in Work/W.
    let m = r.lookup("где я?", "Work/W");
    assert!(m.text.contains("Work/W"));
    let ctx = m.wire.iter().find(|m| m.role == MsgRole::Tool && m.name.as_deref() == Some("get_context")).unwrap();
    assert!(ctx.content.contains("Work/W"), "{}", ctx.content);
}

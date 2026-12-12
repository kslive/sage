//! Offscreen interaction tests of the chat transcript (W11; specs/06 §13.1 transcript items), main
//! thread, `harness = false`, never key / never activated windows, clipboard redirected to a sink.
//! Turns run through the real agent loop + internal MCP tool layer + journal with `FakeProvider`
//! scripts (`rust/tests/fixtures/provider-scripts`), folded exactly like `ChatPanelModel` does
//! (`MessageFolder` off the event stream, coalesced to ≤ 30 Hz, `MessageList::upsert` on main).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use sage_ai::{
    Agent, AgentConfig, AgentEvent, AiEngine, ChangeState, EngineRef, Message, MessageFolder, MessageId, Part, SessionId, StaticProviders,
    TurnHandle, UserInput, WorkspaceState,
};
use sage_app::ui::chat::blocks::ParsedDoc;
use sage_app::ui::chat::cards::{header_engine_text, insert_items, regenerate_items};
use sage_app::ui::chat::code;
use sage_app::ui::chat::transcript::{
    ChatActions, InsertMode, MessageList, OpenTarget, ScopeKind, TranscriptConfig, message_view, set_clipboard_sink, transcript_view,
};
use sage_core::chat_model::ChatContext;
use sage_core::localization::{AppLanguage, set_language};
use sage_design::prelude::*;
use sage_tools::{Scope, SortOrder, ToolRegistry};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TrashPolicy, Vault, VaultOptions};

#[path = "support/chat_fixture.rs"]
mod chat_fixture;
use chat_fixture::{SHORT_ANSWER, long_answer, tokens};

const SIZE: Size = Size { width: 900.0, height: 700.0 };

fn scripts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/provider-scripts")
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// Synthetic vault with the paths the provider scripts use.
fn make_vault(root: &Path) {
    write(root, "Inbox.md", "# Inbox\n\n- молоко\n- хлеб\n");
    write(root, "Work/W/Meetings/11.12.2026/Синк.md", "# Синк\nОбсудили бюджет.\n");
    write(root, "Work/W/Meetings/11.12.2026/Ретро.md", "# Ретро\nЧто улучшить.\n");
    write(root, "Work/W/Meetings/10.12.2026/План.md", "# План\nПлан на неделю.\n");
    write(root, "Work/W/Meetings/Заметки.md", "# Заметки\n");
    write(root, "Projects/Ideas.md", "# Ideas\n");
}

struct Env {
    _dir: tempfile::TempDir,
    vault: Vault,
    index: SearchIndex,
    agent: Agent,
    session: SessionId,
}

fn env(script: &str) -> Env {
    env_with(Arc::new(sage_ai::FakeProvider::load(&scripts().join(format!("{script}.json"))).unwrap()))
}

fn env_with(provider: Arc<dyn sage_ai::Provider>) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vault");
    std::fs::create_dir_all(&root).unwrap();
    make_vault(&root);
    let vault = Vault::open_with(&root, VaultOptions { watch: false, trash: TrashPolicy::Dir(dir.path().join("trash")) }).unwrap();
    assert!(vault.wait_ready(Duration::from_secs(10)));
    let index = SearchIndex::new(&vault);
    assert!(index.wait_ready(Duration::from_secs(10)));
    let agent = Agent::new(AgentConfig::new(&dir.path().join("support")), ToolRegistry::standard(), StaticProviders::new(provider));
    let session = agent.sessions().create(vault.root(), ChatContext::Vault);
    Env { _dir: dir, vault, index, agent, session }
}

impl Env {
    fn ws(&self) -> WorkspaceState {
        WorkspaceState {
            vault: self.vault.clone(),
            index: self.index.clone(),
            cwd: RelPath::root(),
            current_note: None,
            selection: None,
            scope: Scope::Vault,
            language: AppLanguage::Ru,
            sidebar_sort: SortOrder::Name,
            now: None,
            writes_enabled: true,
            git_commit: false,
        }
    }

    fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.vault.root().join(rel)).ok()
    }

    /// The persisted answer (after undo/accept the agent updates its parts).
    fn stored(&self, id: MessageId) -> Message {
        let s = self.agent.sessions().load(self.session).unwrap();
        s.messages.into_iter().find(|m| m.id == id).unwrap()
    }
}

/// What the panel does with a running turn.
struct Turn {
    events: Arc<Mutex<Vec<AgentEvent>>>,
    handle: TurnHandle,
    folder: MessageFolder,
}

impl Turn {
    fn id(&self) -> MessageId {
        self.folder.message().id
    }
}

fn start(e: &Env, list: &Rc<RefCell<MessageList>>, text: &str) -> Turn {
    let events: Arc<Mutex<Vec<AgentEvent>>> = Arc::default();
    let ev = events.clone();
    let handle = e.agent.send(e.session, UserInput::text(text), e.ws(), Arc::new(move |x| ev.lock().unwrap().push(x)));
    let mut answer = Message::assistant();
    answer.id = handle.answer_id();
    let mut l = list.borrow_mut();
    l.upsert(Message::user(text, vec![]), None);
    l.upsert(answer.clone(), None);
    l.set_running(Some(answer.id));
    Turn { events, handle, folder: MessageFolder::new(answer) }
}

/// One coalesced delivery (≤ 30 Hz): fold the buffered events, upsert, report events seen.
fn deliver(list: &Rc<RefCell<MessageList>>, turn: &mut Turn) -> Vec<AgentEvent> {
    let evs: Vec<AgentEvent> = std::mem::take(&mut *turn.events.lock().unwrap());
    let mut changed = false;
    for ev in &evs {
        changed |= turn.folder.apply(ev).is_some();
    }
    if changed {
        list.borrow_mut().upsert(turn.folder.message().clone(), None);
    }
    evs
}

/// Pumps until `stop(events so far)` or the turn ends; returns whether the turn ended.
fn run_until(w: &TestWindow, list: &Rc<RefCell<MessageList>>, turn: &mut Turn, mut stop: impl FnMut(&[AgentEvent]) -> bool) -> bool {
    let t0 = Instant::now();
    let mut seen: Vec<AgentEvent> = Vec::new();
    loop {
        w.pump(1.0 / 30.0);
        let finished = turn.handle.is_finished();
        seen.extend(deliver(list, turn));
        if finished && turn.events.lock().unwrap().is_empty() {
            list.borrow_mut().set_running(None);
            w.pump(0.3);
            return true;
        }
        if stop(&seen) {
            w.pump(0.05);
            return false;
        }
        assert!(t0.elapsed() < Duration::from_secs(20), "turn timed out");
    }
}

#[derive(Default)]
struct Calls {
    open: Vec<(OpenTarget, bool)>,
    scope: Vec<RelPath>,
    pending: Vec<String>,
    undo_change: Vec<(MessageId, sage_tools::ChangeId)>,
    accept: Vec<(MessageId, sage_tools::ChangeId)>,
    undo_turn: Vec<MessageId>,
    regenerate: Vec<(MessageId, Option<AiEngine>)>,
    insert: Vec<(MessageId, InsertMode)>,
    answer_locally: Vec<MessageId>,
    retry: Vec<MessageId>,
    suggestion: Vec<String>,
    copied: Vec<String>,
}

fn recording_actions(c: &Rc<RefCell<Calls>>) -> Rc<ChatActions> {
    let c1 = c.clone();
    let c2 = c.clone();
    let c3 = c.clone();
    let c4 = c.clone();
    let c5 = c.clone();
    let c6 = c.clone();
    let c7 = c.clone();
    let c8 = c.clone();
    let c9 = c.clone();
    let c10 = c.clone();
    let c11 = c.clone();
    Rc::new(ChatActions {
        on_open: Rc::new(move |t, r| c1.borrow_mut().open.push((t, r))),
        on_scope_folder: Rc::new(move |p| c2.borrow_mut().scope.push(p)),
        on_pending_click: Rc::new(move |id| c3.borrow_mut().pending.push(id)),
        on_undo_change: Rc::new(move |m, id| c4.borrow_mut().undo_change.push((m, id))),
        on_accept_change: Rc::new(move |m, id| c5.borrow_mut().accept.push((m, id))),
        on_undo_turn: Rc::new(move |m| c6.borrow_mut().undo_turn.push(m)),
        on_regenerate: Rc::new(move |m, e| c7.borrow_mut().regenerate.push((m, e))),
        on_insert: Rc::new(move |m, i| c8.borrow_mut().insert.push((m, i))),
        on_answer_locally: Rc::new(move |m| c9.borrow_mut().answer_locally.push(m)),
        on_retry: Rc::new(move |m| c10.borrow_mut().retry.push(m)),
        on_suggestion: Rc::new(move |s| c11.borrow_mut().suggestion.push(s)),
        ..ChatActions::default()
    })
}

struct Ui {
    list: Rc<RefCell<MessageList>>,
    calls: Rc<RefCell<Calls>>,
    host: Host,
    w: TestWindow,
    cfg: Rc<RefCell<TranscriptConfig>>,
}

fn ui() -> Ui {
    let list = Rc::new(RefCell::new(MessageList::default()));
    let calls = Rc::new(RefCell::new(Calls::default()));
    let cfg = Rc::new(RefCell::new(TranscriptConfig { actions: recording_actions(&calls), engine_label: "DeepSeek".into(), ..TranscriptConfig::default() }));
    let c2 = calls.clone();
    set_clipboard_sink(Some(Rc::new(move |s: &str| c2.borrow_mut().copied.push(s.to_string()))));
    let (l2, cf2) = (list.clone(), cfg.clone());
    let host = Host::new(move || transcript_view(l2.clone(), cf2.borrow().clone()).background(palette().bg));
    let w = TestWindow::new(&host, SIZE);
    w.pump(0.1);
    Ui { list, calls, host, w, cfg }
}

impl Ui {
    fn render(&self) {
        self.host.render_now();
        self.w.pump(0.05);
    }

    fn texts(&self) -> Vec<String> {
        self.host.texts().into_iter().map(|(s, _)| s).collect()
    }

    fn has_text(&self, needle: &str) -> bool {
        self.texts().iter().any(|s| s.contains(needle))
    }

    fn frame_containing(&self, needle: &str) -> Option<Rect> {
        self.host.texts().into_iter().find(|(s, _)| s.contains(needle)).map(|(_, r)| r)
    }

    /// Buttons of the row right under the text containing `needle`, left to right.
    fn action_buttons(&self, needle: &str) -> Vec<Rect> {
        let t = self.frame_containing(needle).unwrap_or_else(|| panic!("no text «{needle}»"));
        let below: Vec<Rect> = self.host.button_frames().into_iter().filter(|b| b.min_y() >= t.max_y() - 1.0).collect();
        let top = below.iter().map(|b| b.min_y()).fold(f64::INFINITY, f64::min);
        let mut row: Vec<Rect> = below.into_iter().filter(|b| (b.min_y() - top).abs() < 6.0).collect();
        row.sort_by(|a, b| a.min_x().total_cmp(&b.min_x()));
        assert!(row.len() >= 2, "action row buttons: {row:?}");
        row
    }

    fn click_text(&self, needle: &str) {
        let r = self.host.frame_of_text(needle).or_else(|| self.frame_containing(needle)).unwrap_or_else(|| panic!("no text «{needle}» in {:?}", self.texts()));
        self.w.driver().click(Point::new(r.min_x() + 4.0, r.mid_y()));
        self.w.pump(0.3);
    }
}

fn check(name: &str, f: impl FnOnce()) {
    let t0 = Instant::now();
    f();
    eprintln!("ok  {name} ({:.0} ms)", t0.elapsed().as_secs_f64() * 1000.0);
}

// ---------------------------------------------------------------------------------------- checks

/// Trace open while running, folded into «N шагов ▸» at turn end, expand/collapse, node rows,
/// links → editor, «Сделать областью чата», header engine.
fn folder_listing() {
    let e = env("folder-listing");
    let u = ui();
    let mut turn = start(&e, &u.list, "Что в папке Work/W/Meetings?");
    let id = turn.id();
    let mut saw_open_while_running = false;
    let ended = run_until(&u.w, &u.list, &mut turn, |_| {
        if u.list.borrow().trace_folded(id) == Some(false) {
            saw_open_while_running = true;
        }
        false
    });
    assert!(ended);
    assert!(saw_open_while_running, "trace open while the answer runs");
    u.render();
    assert_eq!(u.list.borrow().trace_folded(id), Some(true), "folded at turn end");
    assert!(u.has_text("2 шага") || u.has_text("шаг"), "fold row: {:?}", u.texts());
    let header = u.texts().into_iter().find(|s| s.contains("DeepSeek")).expect("header shows the engine");
    assert!(header.contains("deepseek-flash"), "{header}");

    // Expand the folded trace, then the list node.
    u.click_text("шаг");
    assert_eq!(u.list.borrow().trace_folded(id), Some(false));
    u.click_text("Посмотрел Work/W/Meetings");
    assert!(u.has_text("Заметки"), "list rows shown: {:?}", u.texts());
    // Note row → editor.
    u.click_text("Заметки");
    let open = u.calls.borrow().open.last().cloned();
    assert_eq!(open, Some((OpenTarget::Note(RelPath::new("Work/W/Meetings/Заметки.md").unwrap()), false)));
    // Folder row: hover shows «Сделать областью чата».
    let r = u.frame_containing("11.12.2026").expect("folder row");
    u.w.driver().move_to(Point::new(r.mid_x(), r.mid_y()));
    u.w.pump(0.2);
    u.render();
    u.click_text("Сделать областью чата");
    assert_eq!(u.calls.borrow().scope.last().map(|p| p.as_str().to_string()).as_deref(), Some("Work/W/Meetings/11.12.2026"));

    // A link in the answer.
    let links = u.host.frames_of_link("Work/W/Meetings/10.12.2026/");
    assert!(!links.is_empty(), "answer link laid out");
    let l = links[links.len() - 1];
    u.w.driver().click(Point::new(l.mid_x(), l.mid_y()));
    u.w.pump(0.2);
    assert_eq!(u.calls.borrow().open.last().cloned(), Some((OpenTarget::Href("Work/W/Meetings/10.12.2026/".into()), false)));
    u.w.driver().click_with(Point::new(l.mid_x(), l.mid_y()), Modifiers::COMMAND);
    u.w.pump(0.2);
    assert_eq!(u.calls.borrow().open.last().map(|o| o.1), Some(true), "⌘-click reveals");

    // Collapse again via the node chevron row → fold row.
    u.click_text("шаг");
    assert_eq!(u.list.borrow().trace_folded(id), Some(true));

    // Copy markdown / ⌥ plain (icon buttons of the action row: the first buttons under the answer).
    let row = u.action_buttons("Открыть какую-нибудь?");
    let r = row[0];
    u.w.driver().click(Point::new(r.mid_x(), r.mid_y()));
    u.w.pump(0.1);
    let md = u.list.borrow().get(id).unwrap().text.clone();
    assert_eq!(u.calls.borrow().copied.last(), Some(&md));
    u.w.driver().click_with(Point::new(r.mid_x(), r.mid_y()), Modifiers::OPTION);
    u.w.pump(0.1);
    let plain = u.calls.borrow().copied.last().cloned().unwrap();
    assert!(!plain.contains("**") && plain.contains("Work/W/Meetings"), "{plain}");

    // Regenerate (↻) and with another engine (menu items), insert modes.
    let r = row[1];
    u.w.driver().click(Point::new(r.mid_x(), r.mid_y()));
    u.w.pump(0.1);
    assert_eq!(u.calls.borrow().regenerate.last().cloned(), Some((id, None)));
    let actions = u.cfg.borrow().actions.clone();
    for it in regenerate_items(id, &actions).into_iter().filter(|i| i.title.contains("GLM")) {
        (it.action.unwrap())();
    }
    assert_eq!(u.calls.borrow().regenerate.last().cloned(), Some((id, Some(AiEngine::Glm))));
    for it in insert_items(id, &actions) {
        (it.action.unwrap())();
    }
    assert_eq!(u.calls.borrow().insert.iter().map(|x| x.1).collect::<Vec<_>>(), vec![InsertMode::AtCursor, InsertMode::Append, InsertMode::NewNote]);
}

/// Change node: stays open while unreviewed; «Отменить» restores the bytes; «Принять» lets it fold.
fn edit_note() {
    for undo in [true, false] {
        let e = env("edit-note");
        let before = e.read("Inbox.md").unwrap();
        let u = ui();
        let mut turn = start(&e, &u.list, "Поправь молоко");
        let id = turn.id();
        assert!(run_until(&u.w, &u.list, &mut turn, |_| false));
        u.render();
        assert_ne!(e.read("Inbox.md").unwrap(), before, "edit applied");
        assert_eq!(u.list.borrow().trace_folded(id), Some(false), "unreviewed change keeps the trace open");
        assert!(u.has_text("Изменил «Inbox»"), "{:?}", u.texts());
        assert!(u.has_text("+1") && u.has_text("−1"), "diff counts");
        // The added line is split into prefix / marked word change: «- молоко» + « 2 л».
        assert!(u.has_text("2 л") && u.has_text("- молоко"), "diff lines: {:?}", u.texts());
        if undo {
            u.click_text("Отменить");
            let (m, cid) = u.calls.borrow().undo_change.last().cloned().expect("undo clicked");
            e.agent.undo_change(&e.vault, e.session, m, &cid).unwrap();
            assert_eq!(e.read("Inbox.md").unwrap(), before, "undo restores the bytes");
        } else {
            u.click_text("Принять");
            let (m, cid) = u.calls.borrow().accept.last().cloned().expect("accept clicked");
            e.agent.accept_change(e.session, m, &cid);
        }
        u.list.borrow_mut().upsert(e.stored(id), None);
        u.render();
        let stored = e.stored(id);
        let state = stored.parts.iter().find_map(|p| if let Part::Change { state, .. } = p { Some(state.clone()) } else { None });
        assert_eq!(state, Some(if undo { ChangeState::Undone } else { ChangeState::Accepted }));
        assert_eq!(u.list.borrow().trace_folded(id), Some(true), "reviewed change lets the trace fold");
        if !undo {
            // «Отменить изменения ответа» only while a change is applied.
            u.click_text("шаг");
            assert!(u.has_text("Отменить изменения ответа"));
            u.click_text("Отменить изменения ответа");
            assert_eq!(u.calls.borrow().undo_turn.last().copied(), Some(id));
        }
    }
}

/// Pending node while the dock waits; click → dock focus hook; decision → ✓ / «Отменено».
fn delete_confirm() {
    for approve in [true, false] {
        let e = env("delete-confirm");
        let u = ui();
        let mut turn = start(&e, &u.list, "Удали Inbox");
        let id = turn.id();
        let ended = run_until(&u.w, &u.list, &mut turn, |seen| seen.iter().any(|x| matches!(x, AgentEvent::ConfirmRequired { .. })));
        assert!(!ended, "turn waits for the confirmation");
        u.render();
        assert!(u.has_text("Ждёт подтверждения: удалить 1 заметку"), "{:?}", u.texts());
        u.click_text("Ждёт подтверждения");
        let cid = u.calls.borrow().pending.last().cloned().expect("pending click → dock");
        turn.handle.confirm(&cid, approve);
        assert!(run_until(&u.w, &u.list, &mut turn, |_| false));
        u.render();
        let folded = u.list.borrow().trace_folded(id);
        if approve {
            assert!(e.read("Inbox.md").is_none(), "deleted to the trash");
            assert_eq!(folded, Some(true), "confirmed delete is reviewed: trace folds");
            u.click_text("шаг");
            assert!(u.has_text("Удалил 1 заметку в Корзину"), "{:?}", u.texts());
        } else {
            assert!(e.read("Inbox.md").is_some());
            u.click_text("шаг");
            assert!(u.has_text("Отменено"), "{:?}", u.texts());
        }
        assert!(!u.has_text("Ждёт подтверждения"));
    }
}

/// Cloud error card: title, «Повторить», «Ответить локально».
fn cloud_timeout() {
    let e = env("cloud-timeout");
    let u = ui();
    let mut turn = start(&e, &u.list, "Что по ретро?");
    let id = turn.id();
    assert!(run_until(&u.w, &u.list, &mut turn, |_| false));
    u.render();
    assert!(u.has_text("GLM не ответил вовремя"), "{:?}", u.texts());
    u.click_text("Ответить локально");
    assert_eq!(u.calls.borrow().answer_locally.last().copied(), Some(id));
    u.click_text("Повторить");
    assert_eq!(u.calls.borrow().retry.last().copied(), Some(id));
    // Without a local model the action is not offered.
    u.cfg.borrow_mut().local_ready = false;
    u.render();
    assert!(!u.has_text("Ответить локально"));
}

/// Cloud 5xx = the provider's side, never «нет сети»: DeepSeek 503 from the kit-cloud mock through
/// the real `CloudChatProvider` → server card with «Повторить» + «Ответить локально», one request.
fn cloud_server_503() {
    use kit_cloud::mock::{MockReply, MockRule, MockScript, MockServer, MockWhen};
    use kit_cloud::{CloudCredential, CloudProvider};
    let server = MockServer::start(MockScript::new(vec![MockRule::new(
        MockWhen { provider: Some("deepseek".into()), endpoint: Some("chat".into()), ..Default::default() },
        MockReply::error(503),
    )]))
    .unwrap();
    let cred = CloudCredential::new(CloudProvider::DeepSeek, "sk-test");
    let e = env_with(Arc::new(sage_ai::CloudChatProvider::new(server.client(), cred, "deepseek-flash", false)));
    let u = ui();
    let mut turn = start(&e, &u.list, "Что по ретро?");
    let id = turn.id();
    assert!(run_until(&u.w, &u.list, &mut turn, |_| false));
    u.render();
    assert_eq!(server.requests().iter().filter(|r| r.endpoint == "chat").count(), 1, "one request, no retries");
    assert!(u.has_text("DeepSeek не отвечает — ошибка на стороне сервера"), "{:?}", u.texts());
    assert!(!u.has_text("нет сети") && !u.has_text("недоступен"), "{:?}", u.texts());
    assert!(u.has_text("Повторить") && u.has_text("Ответить локально"), "{:?}", u.texts());
    u.click_text("Ответить локально");
    assert_eq!(u.calls.borrow().answer_locally.last().copied(), Some(id));
    u.click_text("Повторить");
    assert_eq!(u.calls.borrow().retry.last().copied(), Some(id));
}

/// Header shows the engine that actually answered.
fn header_engine() {
    let mut m = Message::assistant();
    m.engine = Some(EngineRef { engine: AiEngine::Local, model: "qwen3.5-4b".into(), display: "На Mac · Qwen3.5 4B".into() });
    m.instead_of = Some(EngineRef { engine: AiEngine::Glm, model: "glm-4.6".into(), display: "GLM · glm-4.6".into() });
    m.stats = Some(sage_ai::TurnStats { total_ms: 4200, ..Default::default() });
    assert_eq!(header_engine_text(&m, false, "GLM"), "На Mac · Qwen3.5 4B · локально вместо GLM · 4,2 с");
    assert_eq!(header_engine_text(&Message::assistant(), true, "GLM · glm-4.6"), "отвечает · GLM · glm-4.6");
}

/// Consecutive reads fold into «Прочитал N заметок» (layout over a message with real chips).
fn reads_fold() {
    use sage_ai::{StepDetail, StepStatus};
    let mut m = Message::assistant();
    for (i, p) in ["A.md", "B.md", "C.md"].iter().enumerate() {
        let chip = sage_tools::Chip { kind: sage_tools::ChipKind::Note, icon: "📄".into(), text: format!("Читаю «{}»…", p.trim_end_matches(".md")), summary: Some("1 строка".into()), target: Some(p.to_string()), hidden: false };
        m.parts.push(Part::Step {
            call_id: format!("c{i}"),
            tool: "read".into(),
            chip,
            status: StepStatus::Done,
            summary: Some("1 строка".into()),
            detail: Some(StepDetail { args: serde_json::json!({"path": p}), result: Some(serde_json::json!({"path": p, "title": p.trim_end_matches(".md")})), error: None, cached: false, prerun: false }),
        });
    }
    m.parts.push(Part::Text { markdown: "Готово.".into() });
    let l = sage_app::ui::chat::trace::layout(&m);
    assert_eq!(l.nodes.len(), 1);
    assert_eq!(l.nodes[0].label, "Прочитал 3 заметки");
}

/// Empty state: per-engine `askBody`, suggestion chips by scope.
fn empty_state() {
    let u = ui();
    u.render();
    assert!(u.has_text("Отвечает модель на вашем Mac"), "{:?}", u.texts());
    {
        let mut c = u.cfg.borrow_mut();
        c.engine = AiEngine::Glm;
        c.scope = ScopeKind::Folder;
    }
    u.render();
    assert!(u.has_text("Отвечает GLM"), "{:?}", u.texts());
    u.click_text("Что в этой папке?");
    assert_eq!(u.calls.borrow().suggestion.last().map(String::as_str), Some("Что в этой папке?"));
}

fn wait_highlights(w: &TestWindow, n: usize) {
    let t0 = Instant::now();
    while code::cache_len() < n && t0.elapsed() < Duration::from_secs(5) {
        w.pump(0.02);
    }
}

/// Live end-of-turn check. A complete answer and the folded step caption arrive
/// in the same commit, as they do with a local model that has just read one note.
fn trace_frames() {
    use sage_ai::{StepDetail, StepStatus, TurnStats};
    use sage_app::ui::chat::trace::UiToggle;
    let u = ui();
    let mut m = Message::assistant();
    let id = m.id;
    let path = "Протокол встречи с командой.md";
    let name = path.trim_end_matches(".md");
    m.engine = Some(EngineRef {
        engine: AiEngine::Local,
        model: "qwen3-8b-dwq".into(),
        display: "На Mac · Qwen3 8B DWQ".into(),
    });
    let chip = sage_tools::Chip {
        kind: sage_tools::ChipKind::Note,
        icon: "📄".into(),
        text: format!("Читаю «{name}»…"),
        summary: Some("29 строк".into()),
        target: Some(path.into()),
        hidden: false,
    };
    m.parts.push(Part::Step {
        call_id: "r1".into(), tool: "read".into(), chip, status: StepStatus::Done, summary: Some("29 строк".into()),
        detail: Some(StepDetail { args: serde_json::json!({"path": path}), result: Some(serde_json::json!({"path": path, "title": name, "content":"Выбрали темы следующей встречи.\nУточнили сроки."})), error: None, cached: false, prerun: true }),
    });
    m.text = "На встрече обсудили бюджет и уточнили сроки.".into();
    m.parts.push(Part::Text {
        markdown: m.text.clone(),
    });
    u.list.borrow_mut().upsert(Message::user("о чем тут", vec![]), None);
    u.list.borrow_mut().upsert(m.clone(), None);
    u.list.borrow_mut().set_running(Some(id));
    u.render();
    u.w.pump(0.35);
    let out = std::env::var_os("SAGE_TRACE_FRAMES").map(PathBuf::from);
    if let Some(dir) = &out {
        std::fs::create_dir_all(dir).unwrap()
    }
    let frames = |tag: &str, count: usize| {
        u.w.window().display();
        kit_ui::testing::display_layers(&u.host.ns_view());
        let offsets: Vec<_> = (0..count).map(|i| i as f64 / 120.0).collect();
        let imgs = kit_ui::testing::capture_presentation_series(&u.host, 1.0, &offsets).expect("live step frames");
        if let Some(dir) = &out {
            for (i, img) in imgs.iter().enumerate() {
                img.write_png(&dir.join(format!("{tag}-{i:02}.png"))).unwrap();
            }
        }
        imgs
    };
    frames("running", 1);
    let old = u
        .frame_containing("Прочитал")
        .expect("completed read before the answer finishes");
    m.stats = Some(TurnStats {
        total_ms: 2100,
        ..Default::default()
    });
    u.list.borrow_mut().upsert(m, None);
    u.list.borrow_mut().set_running(None);
    // Flush the actual pending transaction. Host::render_now() forces an
    // unanimated render and would silently skip this regression.
    kit_ui::render_now();
    let folded = u.frame_containing("1 шаг").expect("summary of the read");
    let header = u.frame_containing("Qwen").expect("engine label");
    assert!((old.min_y() - folded.min_y()).abs() < 1.0);
    let layers = kit_ui::testing::animated_layers(&u.host.ns_view());
    if !kit_platform::workspace::reduce_motion() {
        assert!(
            layers.iter().any(|l| l.contains("transition.opacity")),
            "missing trace animation: {layers:?}"
        );
    }
    assert!(
        layers
            .iter()
            .all(|l| !l.contains("KitUIDrawLayer") || (!l.contains("\"bounds\"") && !l.contains("\"transition\""))),
        "message letters still animate at turn end: {layers:?}"
    );
    let seq = frames("finish", 29);
    let after = seq.last().unwrap();
    // Count stale letters in blank pixels of the new text. A new caption may
    // fade in, but no frame may paint an old caption behind the new one.
    let extra_ink = |rect: Rect, min_brightness: u8| -> Vec<usize> {
        let start = rect.min_x().floor() as usize;
        let end = (start + 440).min(after.width as usize);
        seq.iter()
            .enumerate()
            .map(|(frame, img)| {
                let mut stray = 0;
                let mut brightest = 0;
                for y in rect.min_y().floor() as usize..rect.max_y().ceil() as usize {
                    for x in start..end {
                        let i = (y * img.width as usize + x) * 4;
                        if after.data[i + 1] < 18 && img.data[i + 1] > 44 {
                            stray += 1;
                        }
                        if x < rect.max_x().ceil() as usize && after.data[i + 1] >= min_brightness {
                            brightest = brightest.max(img.data[i + 1]);
                        }
                    }
                }
                assert!(
                    brightest >= min_brightness,
                    "caption at {rect:?} blank in frame {frame}: {brightest}"
                );
                stray
            })
            .collect()
    };
    let stale = extra_ink(folded, 100);
    let stale_header = extra_ink(header, 40);
    eprintln!("step stale {stale:?}\nheader stale {stale_header:?}");
    u.w.pump(0.32);
    for tag in ["expand", "collapse"] {
        u.list.borrow_mut().toggle(id, UiToggle::Trace);
        kit_ui::render_now();
        assert_eq!(
            u.frame_containing("1 шаг").unwrap().origin,
            folded.origin,
            "disclosure button jumped on {tag}"
        );
        if out.is_some() {
            frames(tag, 29);
        }
        u.w.pump(0.32);
    }
    assert!(stale.iter().all(|n| *n <= 3), "overlapping step labels: {stale:?}");
    assert!(
        stale_header.iter().all(|n| *n <= 3),
        "overlapping engine labels: {stale_header:?}"
    );
}

/// Inspect the real growing paragraph, not just its settled end state. Include
/// Cyrillic, a Markdown style change, a line wrap, and a multi-codepoint glyph.
fn streaming_frames() {
    let u = ui();
    let mut msg = Message::assistant();
    msg.engine = Some(EngineRef { engine: AiEngine::Local, model: "qwen3.5-4b".into(), display: "Qwen3.5 4B".into() });
    u.list.borrow_mut().upsert(Message::user("Что решили на встрече?", vec![]), None);
    u.list.borrow_mut().upsert(msg.clone(), None);
    u.list.borrow_mut().set_running(Some(msg.id));
    u.render();
    let out = std::env::var_os("SAGE_STREAM_FRAMES").map(PathBuf::from);
    let mut shots = Vec::new();
    let mut prefix = None;
    let mut text = String::new();
    let mut peak = 0;
    for (i, chunk) in [
        "Обсудили ", "поиск ", "по заметкам. ", "В пятницу ", "проверим ", "переходы между ",
        "папками, ", "настройки ", "и историю ", "переписки. ", "Оставили **три ", "главных пункта** ",
        "на следующую неделю. ", "✅ ", "Подробности ", "собраны в итоговой заметке.",
    ].into_iter().enumerate() {
        text.push_str(chunk);
        msg.text = text.clone();
        msg.parts = vec![Part::Text { markdown: text.clone() }];
        u.list.borrow_mut().upsert(msg.clone(), None);
        u.host.render_now();
        u.w.pump(0.012);
        assert!(u.has_text("Обсудили"), "lost active text at {i}");
        assert!(!u.has_text("**"), "raw emphasis on frame {i}");
        let layers = kit_ui::testing::animated_layers(&u.host.ns_view());
        assert!(layers.iter().all(|l| !l.contains("\"bounds\"") && !l.contains("\"position\"") && !l.contains("\"transition\"")),
            "moving or double-painted text on frame {i}: {layers:?}");
        peak = peak.max(layers.len());
        // Check the presentation pixels, not just the target frames. In the
        // broken animation an earlier word jumped when a later line wrapped.
        u.w.window().display();
        kit_ui::testing::display_layers(&u.host.ns_view());
        let img = kit_ui::testing::capture_presentation(&u.host, 2.0).unwrap();
        let rect = u.host.texts().into_iter().find(|(s, _)| s.starts_with("Обсудили")).unwrap().1;
        let (x, y) = ((2.0 * rect.min_x()).round() as usize, (2.0 * rect.min_y()).round() as usize);
        let mut word = Vec::new();
        for row in y..y + 32 {
            let start = (row * img.width as usize + x) * 4;
            word.extend_from_slice(&img.data[start..start + 100 * 4]);
        }
        assert!(word.chunks_exact(4).filter(|px| px[1] > 170).count() > 200, "missing prefix at {i}");
        let (x0, y0, pixels) = prefix.get_or_insert_with(|| (x, y, word.clone()));
        assert_eq!((x, y), (*x0, *y0), "moved prefix at {i}");
        assert!(pixels.iter().zip(&word).all(|(a, b)| a.abs_diff(*b) <= 2), "changed prefix at {i}");
        if out.is_some() {
            eprintln!("frame {i}: {:?}", layers.iter().take(6).collect::<Vec<_>>());
            shots.push(img);
        }
        u.w.pump(0.016);
    }
    eprintln!("stream peak layer count {peak}");
    u.list.borrow_mut().set_running(None);
    u.render();
    assert!(u.has_text("итоговой заметке."));
    assert!(u.host.truncated_texts().is_empty());
    if let Some(dir) = out {
        std::fs::create_dir_all(&dir).unwrap();
        for (i, img) in shots.iter().enumerate() {
            img.write_png(&dir.join(format!("text-{i:02}.png"))).unwrap();
        }
    }
}

/// Streaming == final: the streamed answer ends with exactly the blocks and pixels of a fresh render.
fn streaming_parity() {
    let md = long_answer();
    let toks = tokens(&md);
    assert!(toks.len() >= 1800, "≈2k tokens ({})", toks.len());
    let u = ui();
    let mut msg = Message::assistant();
    msg.engine = Some(EngineRef { engine: AiEngine::Glm, model: "glm-4.6".into(), display: "GLM · glm-4.6".into() });
    let id = msg.id;
    u.list.borrow_mut().upsert(Message::user("Сравни подходы", vec![]), None);
    u.list.borrow_mut().upsert(msg.clone(), None);
    u.list.borrow_mut().set_running(Some(id));
    let mut text = String::new();
    // 30 Hz deliveries of ~8 tokens (≈ 240 tok/s).
    for chunk in toks.chunks(8) {
        for t in chunk {
            text.push_str(t);
        }
        msg.text = text.clone();
        msg.parts = vec![Part::Text { markdown: text.clone() }];
        u.list.borrow_mut().upsert(msg.clone(), None);
        u.host.render_now();
    }
    msg.stats = Some(sage_ai::TurnStats { total_ms: 9100, ..Default::default() });
    u.list.borrow_mut().upsert(msg.clone(), None);
    u.list.borrow_mut().set_running(None);
    u.render();
    assert_eq!(ParsedDoc::parse(&md).blocks.len(), sage_app::ui::chat::blocks::parse(&md).len());

    // Fresh list with the final message.
    let fresh = Rc::new(RefCell::new(MessageList::default()));
    fresh.borrow_mut().replace_all(vec![msg.clone()]);
    let cfg = u.cfg.borrow().clone();
    wait_highlights(&u.w, 3);
    let snap = |l: &Rc<RefCell<MessageList>>| {
        let v = message_view(l, id, &cfg);
        snapshot(v, &SnapshotOptions { proposal: Some(Size::new(720.0, 6000.0)), scale: 2.0, color_scheme: ColorScheme::Dark, time: None }).unwrap()
    };
    // Let both lists pick up the highlighting before comparing.
    let (_, _) = (snap(&u.list), snap(&fresh));
    u.w.pump(0.3);
    let (a, b) = (snap(&u.list), snap(&fresh));
    assert_eq!((a.width, a.height), (b.width, b.height));
    let diff = a.data.iter().zip(&b.data).filter(|(x, y)| x != y).count();
    let out = std::env::temp_dir().join("sage-chat-transcript");
    std::fs::create_dir_all(&out).unwrap();
    a.write_png(&out.join("streamed.png")).unwrap();
    b.write_png(&out.join("final.png")).unwrap();
    assert_eq!(diff, 0, "streamed vs final differ in {diff} bytes ({})", out.display());
}

/// 1000 messages: ≤ 30 materialized on open; autoscroll + «↓ Новое».
fn virtualization_and_autoscroll() {
    let u = ui();
    let mut msgs = Vec::new();
    let md = SHORT_ANSWER;
    for i in 0..500 {
        msgs.push(Message::user(format!("Вопрос {i}"), vec![]));
        let mut a = Message::assistant();
        a.text = md.into();
        a.parts = vec![Part::Text { markdown: md.into() }];
        msgs.push(a);
    }
    let last = msgs.last().unwrap().id;
    u.list.borrow_mut().replace_all(msgs);
    let t0 = Instant::now();
    u.host.render_now();
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    u.w.pump(0.2);
    let built = u.list.borrow().built_rows();
    eprintln!("    open 1000: {open_ms:.1} ms first render, {built} rows built");
    assert!(built <= 30, "{built} rows materialized");
    assert!(u.list.borrow().is_following());
    // Scroll up → stop following; new content → pill; click → back to the bottom.
    let mid = Point::new(SIZE.width / 2.0, SIZE.height / 2.0);
    for _ in 0..10 {
        u.w.driver().scroll(mid, 0.0, -120.0);
        u.w.pump(0.02);
    }
    assert!(!u.list.borrow().is_following(), "user scrolled up");
    let mut extra = Message::assistant();
    extra.text = "Новый ответ".into();
    extra.parts = vec![Part::Text { markdown: "Новый ответ".into() }];
    u.list.borrow_mut().upsert(extra, None);
    u.render();
    assert!(u.list.borrow().has_new_content());
    u.click_text("Новое");
    u.w.pump(0.5);
    assert!(u.list.borrow().is_following() && !u.list.borrow().has_new_content());
    let _ = last;
}

/// Idle: nothing streaming → no renders (no timers).
fn idle_is_quiet() {
    let e = env("folder-listing");
    let u = ui();
    let mut turn = start(&e, &u.list, "Что в папке?");
    assert!(run_until(&u.w, &u.list, &mut turn, |_| false));
    u.w.pump(0.5);
    kit_ui::host::record_render_stats(true);
    let _ = kit_ui::host::take_render_stats();
    u.w.pump(1.0);
    let n = kit_ui::host::take_render_stats().len();
    kit_ui::host::record_render_stats(false);
    eprintln!("    idle renders in 1 s: {n}");
    assert!(n <= 1, "{n} renders while idle");
}

fn main() {
    sage_core::test_support::install_identity();
    SageFonts::register().expect("fonts");
    set_language(AppLanguage::Ru);
    set_palette(ThemePalette::dark(AccentPreset::GREEN));
    if std::env::args().nth(1).as_deref() == Some("streaming_frames") {
        return check("streaming_frames", streaming_frames);
    }
    if std::env::args().nth(1).as_deref() == Some("trace_frames") {
        return check("trace_frames", trace_frames);
    }
    check("header_engine", header_engine);
    check("reads_fold", reads_fold);
    check("empty_state", empty_state);
    check("folder_listing", folder_listing);
    check("edit_note", edit_note);
    check("delete_confirm", delete_confirm);
    check("cloud_timeout", cloud_timeout);
    check("cloud_server_503", cloud_server_503);
    check("streaming_parity", streaming_parity);
    check("streaming_frames", streaming_frames);
    check("trace_frames", trace_frames);
    check("virtualization_and_autoscroll", virtualization_and_autoscroll);
    check("idle_is_quiet", idle_is_quiet);
    set_clipboard_sink(None);
    eprintln!("chat_transcript: all checks passed");
}

//! `chat_stream_tools` against the scripted mock server (never the real APIs) + SSE goldens.
//! Goldens: `fixtures/sse/<name>.sse` → `<name>.events.json`; re-bless with `KIT_CLOUD_BLESS=1`.

use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use kit_cloud::mock::{FIXTURES, MockReply, MockRule, MockScript, MockServer, MockWhen};
use kit_cloud::{
    ChatError, ChatRequest, CloudCredential, CloudEvent, CloudMessage, CloudProvider, CloudRegion, FinishReason,
    StreamTimeouts, TimeoutKind, TurnCollector, decode_sse,
};
use kit_platform::http::CancelToken;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------------------------
// Goldens

fn replay(body: &str) -> Value {
    let mut events = vec![];
    let r = decode_sse(body, &mut |e| events.push(e));
    json!({"events": events, "result": match r { Ok(()) => "ok".to_string(), Err(e) => format!("{e:?}") }})
}

#[test]
fn sse_goldens() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/sse");
    let bless = std::env::var_os("KIT_CLOUD_BLESS").is_some();
    for (name, body) in FIXTURES {
        let got = replay(body);
        let path = dir.join(format!("{name}.events.json"));
        if bless {
            std::fs::write(&path, serde_json::to_string_pretty(&got).unwrap() + "\n").unwrap();
            continue;
        }
        let want: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("missing {path:?}")))
            .unwrap();
        assert_eq!(got, want, "golden {name}");
    }
}

/// Event streams the goldens pin, checked semantically (so a bad bless can't hide a regression).
#[test]
fn golden_semantics() {
    let run = |name: &str| {
        let body = kit_cloud::mock::fixture(name).unwrap();
        let mut c = TurnCollector::default();
        let mut evs = vec![];
        let r = decode_sse(body, &mut |e| {
            c.push(&e);
            evs.push(e)
        });
        (c, evs, r)
    };
    let (c, _, r) = run("deepseek_tool_calls_parallel");
    r.unwrap();
    let calls = c.message().tool_calls;
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].arguments, r#"{"path":"Work/W/Meetings"}"#);
    assert_eq!(calls[1].arguments, r#"{"path":"Work/U/Meetings"}"#);
    assert_eq!(calls[1].id, "call_01_Qm3vXr8TzP0aLk2Hc9DdE4Fg");
    assert_eq!(calls[2].name, "search");
    assert_eq!(c.finish, Some(FinishReason::ToolCalls));
    assert_eq!(c.usage.unwrap().cached_tokens, 2048);

    let (c, _, r) = run("deepseek_reasoning");
    r.unwrap();
    assert_eq!(c.reasoning, "Пользователь спрашивает про встречи.");
    assert_eq!(c.text, "Смотрю папки.");
    assert_eq!(c.usage.unwrap().reasoning_tokens, 31);

    let (c, evs, r) = run("deepseek_dsml_leak");
    r.unwrap();
    assert_eq!(c.text, "Сейчас посмотрю папки.\n");
    assert!(evs.iter().all(|e| !matches!(e, CloudEvent::Text(t) if t.contains('｜') || t.contains('<'))));
    let calls = c.message().tool_calls;
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].arguments, r#"{"path":"Work/W/Meetings"}"#);
    assert_eq!(calls[1].arguments, r#"{"path":"Work/U/Meetings"}"#);
    assert_eq!(c.finish, Some(FinishReason::ToolCalls));

    let (c, _, r) = run("deepseek_length");
    r.unwrap();
    assert_eq!(c.finish, Some(FinishReason::Length));

    for (name, reason) in [
        ("glm_abort_sensitive", "sensitive"),
        ("glm_context_exceeded", "model_context_window_exceeded"),
        ("deepseek_insufficient_resource", "insufficient_system_resource"),
    ] {
        let (c, evs, r) = run(name);
        r.unwrap();
        assert_eq!(c.aborted.as_deref(), Some(reason), "{name}");
        assert!(!evs.iter().any(|e| matches!(e, CloudEvent::Done { .. })), "{name}: no Done after Abort");
    }

    let (_, _, r) = run("deepseek_stream_error");
    assert!(matches!(r, Err(ChatError::RateLimited { .. })), "{r:?}");

    let (c, _, r) = run("glm_tool_stream");
    r.unwrap();
    assert_eq!(c.reasoning, "Посмотрю папку.");
    assert_eq!(c.message().tool_calls[0].arguments, r#"{"path": "Work/W/Meetings/2026-12-11.md"}"#);

    let (c, _, r) = run("glm_tool_single_chunk");
    r.unwrap();
    assert_eq!(c.text, "Сейчас создам заметку.");
    let call = &c.message().tool_calls[0];
    assert_eq!(call.name, "create");
    assert_eq!(call.arguments_json().unwrap(), json!({"path": "Inbox/Идея.md", "content": "# Идея\n\nТекст"}));

    let (c, _, r) = run("glm_text_reasoning");
    r.unwrap();
    assert_eq!((c.text.as_str(), c.reasoning.as_str()), ("В папке 3 заметки.", "Нужно ответить кратко."));
    assert_eq!(c.usage.unwrap().cached_tokens, 512);
}

// ---------------------------------------------------------------------------------------------
// End to end over HTTP

const FAST: StreamTimeouts = StreamTimeouts {
    connect: Duration::from_millis(700),
    first_token: Duration::from_millis(700),
    idle: Duration::from_millis(700),
};

fn ds(key: &str) -> CloudCredential {
    CloudCredential::new(CloudProvider::DeepSeek, key)
}

fn glm(key: &str) -> CloudCredential {
    CloudCredential::new(CloudProvider::Glm, key)
}

fn list_tool() -> Value {
    json!({"name": "list", "description": "List a vault folder", "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}})
}

fn req(model: &str, user: &str) -> ChatRequest {
    let mut r = ChatRequest::new(model, vec![CloudMessage::system("You are Sage."), CloudMessage::user(user)]);
    r.timeouts = FAST;
    r
}

struct Run {
    events: Vec<CloudEvent>,
    result: Result<(), ChatError>,
    elapsed: Duration,
    turn: TurnCollector,
}

fn run(server: &MockServer, cred: &CloudCredential, r: &ChatRequest) -> Run {
    run_with(server, cred, r, &CancelToken::new())
}

fn run_with(server: &MockServer, cred: &CloudCredential, r: &ChatRequest, cancel: &CancelToken) -> Run {
    let t = Instant::now();
    let mut events = vec![];
    let mut turn = TurnCollector::default();
    let result = server.client().chat_stream_tools(cred, r, cancel, &mut |e| {
        turn.push(&e);
        events.push(e)
    });
    Run { events, result, elapsed: t.elapsed(), turn }
}

fn done_count(evs: &[CloudEvent]) -> usize {
    evs.iter().filter(|e| matches!(e, CloudEvent::Done { .. })).count()
}

#[test]
fn deepseek_text_and_request_shape() {
    let server = MockServer::start(MockScript::default()).unwrap();
    let r = run(&server, &ds("sk-test"), &req("deepseek-flash", "здарова"));
    r.result.unwrap();
    assert_eq!(r.turn.text, "Mock answer: здарова");
    assert_eq!(r.turn.reasoning, "");
    assert_eq!(r.turn.finish, Some(FinishReason::Stop));
    assert!(r.turn.usage.is_some());
    assert_eq!(done_count(&r.events), 1);
    assert!(r.events.iter().filter(|e| matches!(e, CloudEvent::Text(_))).count() > 1, "streamed in pieces");
    let seen = &server.requests()[0];
    assert_eq!(seen.path, "/deepseek/chat/completions");
    assert_eq!(seen.header("authorization"), Some("Bearer sk-test"));
    assert_eq!(seen.header("accept"), Some("text/event-stream"));
    assert_eq!(seen.body["thinking"], json!({"type": "disabled"}));
    assert_eq!(seen.body["stream"], json!(true));
}

#[test]
fn deepseek_parallel_tool_calls_then_answer_with_reasoning_passback() {
    let server = MockServer::start(MockScript::default()).unwrap();
    let cred = ds("mock-tools");
    let mut r1 = req("deepseek-flash", "какие встречи у меня были вчера по папкам meetings");
    r1.tools = vec![list_tool()];
    r1.thinking = true; // «Думать дольше»
    let step1 = run(&server, &cred, &r1);
    step1.result.unwrap();
    assert!(!step1.turn.reasoning.is_empty());
    let msg = step1.turn.message();
    assert_eq!(msg.tool_calls.len(), 2);
    assert_eq!(msg.tool_calls[0].arguments_json().unwrap(), json!({"path": "Work/W/Meetings"}));
    assert_eq!(msg.tool_calls[1].arguments_json().unwrap(), json!({"path": "Work/U/Meetings"}));
    assert_eq!(step1.turn.finish, Some(FinishReason::ToolCalls));
    // Name deltas arrive before the arguments finish (chips can show early).
    let first_name = step1.events.iter().position(|e| matches!(e, CloudEvent::ToolCallDelta { name: Some(_), .. })).unwrap();
    assert!(first_name < step1.events.len() - 3);

    let mut r2 = r1.clone();
    r2.messages.push(msg.clone());
    for c in &msg.tool_calls {
        r2.messages.push(CloudMessage::tool(c.id.clone(), "2026-12-11 Планёрка.md"));
    }
    let step2 = run(&server, &cred, &r2);
    step2.result.unwrap();
    assert_eq!(step2.turn.text, "Нашёл встречи в обеих папках Meetings.");
    let body = &server.requests()[1].body;
    assert_eq!(body["thinking"], json!({"type": "enabled"}));
    assert_eq!(body["reasoning_effort"], json!("high"));
    let a = &body["messages"][2];
    assert_eq!(a["role"], json!("assistant"));
    assert_eq!(a["reasoning_content"], json!(msg.reasoning_content.unwrap()));
    assert_eq!(a["tool_calls"][1]["id"], json!(msg.tool_calls[1].id));
    assert_eq!(body["messages"][3]["tool_call_id"], json!(msg.tool_calls[0].id));
}

#[test]
fn recorded_fixture_over_http_and_script_rules() {
    let script = MockScript::new(vec![
        MockRule::new(
            MockWhen { last_user_contains: Some("встречи".into()), ..Default::default() },
            MockReply::fixture("deepseek_tool_calls_parallel"),
        )
        .times(1),
        MockRule::new(MockWhen { provider: Some("deepseek".into()), ..Default::default() }, MockReply::text("после правила")),
    ]);
    let server = MockServer::start(script).unwrap();
    let r = run(&server, &ds("sk"), &req("deepseek-flash", "Встречи вчера?"));
    r.result.unwrap();
    assert_eq!(r.turn.message().tool_calls.len(), 3);
    // `times: 1` used up → the next rule answers.
    let r = run(&server, &ds("sk"), &req("deepseek-flash", "Встречи вчера?"));
    assert_eq!(r.turn.text, "после правила");
}

#[test]
fn glm_tool_stream_and_single_chunk_calls() {
    let server = MockServer::start(MockScript::new(vec![MockRule::new(
        MockWhen { provider: Some("glm".into()), tool_results: Some(0), ..Default::default() },
        MockReply::tool_calls(vec![("list", json!({"path": "Проекты/Sage"}))]),
    )]))
    .unwrap();
    for (model, streamed) in [("glm-4.6", true), ("glm-4.5", false)] {
        let mut r = req(model, "что в папке Sage?");
        r.tools = vec![list_tool()];
        let run = run(&server, &glm("sk-glm"), &r);
        run.result.unwrap();
        let calls = run.turn.message().tool_calls;
        assert_eq!(calls.len(), 1, "{model}");
        assert_eq!(calls[0].arguments_json().unwrap(), json!({"path": "Проекты/Sage"}));
        let deltas = run.events.iter().filter(|e| matches!(e, CloudEvent::ToolCallDelta { .. })).count();
        assert_eq!(deltas > 1, streamed, "{model}: {deltas} deltas");
        let seen = server.requests().pop().unwrap();
        assert_eq!(seen.path, "/glm/chat/completions");
        assert_eq!(seen.header("accept-language"), Some("en-US,en"));
        assert_eq!(seen.body["tool_choice"], json!("auto"));
        assert_eq!(seen.body.get("tool_stream").is_some(), streamed);
        assert_eq!(seen.body["thinking"], json!({"type": "disabled"}));
    }
}

type IsClass = fn(&ChatError) -> bool;

#[test]
fn typed_errors_for_both_providers() {
    let server = MockServer::start(MockScript::default()).unwrap();
    let cases: [(&str, IsClass); 7] = [
        ("bad-key", |e| matches!(e, ChatError::Auth(_))),
        ("mock-402", |e| matches!(e, ChatError::Quota(_))),
        ("mock-429", |e| matches!(e, ChatError::RateLimited { .. })),
        ("mock-500", |e| matches!(e, ChatError::Server(500, _))),
        ("mock-503", |e| matches!(e, ChatError::Server(503, _) | ChatError::RateLimited { .. })),
        ("mock-context", |e| matches!(e, ChatError::ContextTooLong(_))),
        ("mock-close", |e| matches!(e, ChatError::Unreachable(_))),
    ];
    for (key, ok) in cases {
        for cred in [ds(key), glm(key)] {
            let model = if cred.provider == CloudProvider::Glm { "glm-5.3-flash" } else { "deepseek-flash" };
            let r = run(&server, &cred, &req(model, "hi"));
            let e = r.result.expect_err(key);
            assert!(ok(&e), "{key} {:?}: {e:?}", cred.provider);
            assert_eq!(done_count(&r.events), 0, "{key}");
        }
    }
    let r = run(&server, &ds("mock-429"), &req("deepseek-flash", "hi"));
    let Err(ChatError::RateLimited { retry_after, .. }) = r.result else { panic!("{:?}", r.result) };
    assert_eq!(retry_after, Some(Duration::from_secs(2)));
}

#[test]
fn unreachable_host() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    drop(l);
    let client = kit_cloud::CloudClient::with_base(base);
    let e = client.chat_stream_tools(&ds("k"), &req("deepseek-flash", "hi"), &CancelToken::new(), &mut |_| {}).unwrap_err();
    assert!(matches!(e, ChatError::Unreachable(_)), "{e:?}");
}

#[test]
fn deadlines_fire_once_with_their_kind() {
    let server = MockServer::start(MockScript::default()).unwrap();
    for (key, kind) in [
        ("mock-stall-connect", TimeoutKind::Connect),
        ("mock-stall-first", TimeoutKind::FirstToken),
        ("mock-stall-idle", TimeoutKind::Idle),
    ] {
        let r = run(&server, &ds(key), &req("deepseek-flash", "hi"));
        assert_eq!(r.result, Err(ChatError::Timeout(kind)), "{key}");
        assert!(r.elapsed >= Duration::from_millis(650) && r.elapsed < Duration::from_secs(3), "{key}: {:?}", r.elapsed);
        assert_eq!(done_count(&r.events), 0, "{key}");
        if kind == TimeoutKind::Idle {
            assert!(!r.turn.text.is_empty(), "idle stall comes after the first deltas");
        }
    }
}

#[test]
fn default_deadlines_are_15_60_30() {
    let t = StreamTimeouts::default();
    assert_eq!((t.connect.as_secs(), t.first_token.as_secs(), t.idle.as_secs()), (15, 60, 30));
}

#[test]
fn cancel_is_never_a_provider_error() {
    let server = MockServer::start(MockScript::default()).unwrap();
    let mut slow = req("deepseek-flash", "hi");
    slow.timeouts = StreamTimeouts::default();
    for key in ["mock-stall-connect", "mock-stall-first", "mock-stall-idle"] {
        let cancel = CancelToken::new();
        let c2 = cancel.clone();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            c2.cancel();
        });
        let r = run_with(&server, &ds(key), &slow, &cancel);
        h.join().unwrap();
        assert_eq!(r.result, Err(ChatError::Cancelled), "{key}");
        assert!(r.elapsed < Duration::from_millis(900), "{key}: {:?}", r.elapsed);
    }
    // Cancel mid-stream: nothing is emitted after the cancel.
    let server = MockServer::start(MockScript::new(vec![MockRule::new(
        MockWhen::default(),
        MockReply { chunk_delay_ms: 40, chunk_chars: Some(1), ..MockReply::text("медленный длинный ответ без конца") },
    )]))
    .unwrap();
    let cancel = CancelToken::new();
    let mut events = 0usize;
    let mut after_cancel = 0usize;
    let c = cancel.clone();
    let res = server.client().chat_stream_tools(&ds("sk"), &slow, &cancel, &mut |_| {
        if c.is_cancelled() {
            after_cancel += 1;
        }
        events += 1;
        if events == 5 {
            c.cancel();
        }
    });
    assert_eq!(res, Err(ChatError::Cancelled));
    assert_eq!(after_cancel, 0);
    // Already cancelled → no request at all.
    let n = server.requests().len();
    let e = server.client().chat_stream_tools(&ds("sk"), &slow, &cancel, &mut |_| {}).unwrap_err();
    assert_eq!(e, ChatError::Cancelled);
    assert_eq!(server.requests().len(), n);
}

#[test]
fn glm_abort_and_dsml_leak_over_http() {
    let server = MockServer::start(MockScript::default()).unwrap();
    let r = run(&server, &glm("mock-abort"), &req("glm-5.3-flash", "hi"));
    r.result.unwrap();
    assert_eq!(r.turn.aborted.as_deref(), Some("sensitive"));
    assert_eq!(done_count(&r.events), 0);

    let mut q = req("deepseek-flash", "какие встречи у меня были вчера по папкам meetings");
    q.tools = vec![list_tool()];
    let r = run(&server, &ds("mock-dsml"), &q);
    r.result.unwrap();
    assert_eq!(r.turn.text, "Сейчас посмотрю папки.\n");
    let calls = r.turn.message().tool_calls;
    assert_eq!(calls.iter().map(|c| c.arguments_json().unwrap()).collect::<Vec<_>>(), vec![
        json!({"path": "Work/W/Meetings"}),
        json!({"path": "Work/U/Meetings"})
    ]);
    assert_eq!(r.turn.finish, Some(FinishReason::ToolCalls));
}

#[test]
fn region_auto_detect_and_model_lists() {
    let server = MockServer::start(MockScript::default()).unwrap();
    let client = server.client();
    let cancel = CancelToken::new();
    let (region, models) = client.validate_key(CloudProvider::Glm, "cn-key", &cancel).unwrap();
    assert_eq!(region, CloudRegion::China);
    assert_eq!(models, vec!["glm-5.3-flash", "glm-5.4", "glm-4.6"]);
    let paths: Vec<String> = server.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(paths, vec!["/glm/models", "/glm-cn/models"]);

    let (region, _) = client.validate_key(CloudProvider::Glm, "sk-global", &cancel).unwrap();
    assert_eq!(region, CloudRegion::Global);
    let e = client.validate_key(CloudProvider::Glm, "bad-key", &cancel).unwrap_err();
    assert!(e.is_auth());
    let (region, models) = client.validate_key(CloudProvider::DeepSeek, "sk-ds", &cancel).unwrap();
    assert_eq!((region, models), (CloudRegion::Global, vec!["deepseek-flash".to_string(), "deepseek-v4-pro".to_string()]));

    // A China credential streams from the China endpoint.
    let cred = CloudCredential { region: CloudRegion::China, ..glm("cn-key") };
    run(&server, &cred, &req("glm-5.3-flash", "hi")).result.unwrap();
    assert_eq!(server.requests().pop().unwrap().path, "/glm-cn/chat/completions");
}

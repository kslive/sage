//! DeepSeek / GLM through the real `CloudChatProvider` + kit-cloud mock server (scripted SSE) + the real
//! internal MCP tool layer — the cloud half of checkpoint J1, headless.

mod common;

use std::sync::Arc;

use common::{Recorder, env, env_with};
use kit_cloud::mock::{MockReply, MockRule, MockScript, MockServer, MockWhen};
use kit_cloud::{CloudCredential, CloudProvider};
use sage_ai::{AgentError, AgentEvent, CloudChatProvider, Part, Provider, UserInput};
use serde_json::json;

fn provider(server: &MockServer, p: CloudProvider, key: &str) -> Arc<CloudChatProvider> {
    Arc::new(CloudChatProvider::new(server.client(), CloudCredential::new(p, key.to_string()), "deepseek-flash", false))
}

#[test]
fn folder_listing_on_deepseek_mock_uses_native_tools() {
    let script = MockScript::new(vec![
        MockRule::new(
            MockWhen { tool_results: Some(0), offers_tool: Some("list".into()), ..Default::default() },
            MockReply::tool_calls(vec![("list", json!({ "path": "Work/W/Meetings" }))]),
        ),
        MockRule::new(MockWhen { last_role: Some("tool".into()), ..Default::default() }, MockReply::text("В папке Work/W/Meetings: две папки и заметка.")),
    ]);
    let server = MockServer::start(script).unwrap();
    let e = env(provider(&server, CloudProvider::DeepSeek, "sk-test"));
    let rec = Recorder::default();
    let out = e.agent.send(e.session(), UserInput::text("что лежит в папке Work/W/Meetings"), e.ws(), rec.sink()).wait();
    assert_eq!(out.error, None, "{:?}", out.message.parts);
    assert_eq!(out.message.text, "В папке Work/W/Meetings: две папки и заметка.");
    assert!(out.message.parts.iter().any(|p| matches!(p, Part::Step { tool, .. } if tool == "list")));
    let reqs = server.requests();
    let chat: Vec<_> = reqs.iter().filter(|r| r.endpoint == "chat").collect();
    assert_eq!(chat.len(), 2);
    let body = &chat[1].body;
    // Thinking disabled by default, native tools offered, tool result carries the exact children.
    assert_eq!(body["thinking"]["type"], "disabled");
    assert!(body["tools"].as_array().unwrap().iter().any(|t| t["function"]["name"] == "list"));
    let tool_msg = body["messages"].as_array().unwrap().iter().rev().find(|m| m["role"] == "tool").unwrap();
    let content = tool_msg["content"].as_str().unwrap();
    for child in ["10.12.2026", "11.12.2026", "Заметки"] {
        assert!(content.contains(child), "{child} in {content}");
    }
    assert!(!content.contains("Стендап"));
}

#[test]
fn parallel_calls_and_dsml_leak() {
    let server = MockServer::start(MockScript::default()).unwrap();
    let e = env(provider(&server, CloudProvider::DeepSeek, "mock-tools"));
    let rec = Recorder::default();
    let out = e.agent.send(e.session(), UserInput::text("встречи в обеих Meetings"), e.ws(), rec.sink()).wait();
    assert_eq!(out.error, None);
    assert_eq!(rec.tool_finished().len(), 2, "two parallel list calls executed");

    let e2 = env(provider(&server, CloudProvider::DeepSeek, "mock-dsml"));
    let rec2 = Recorder::default();
    let out2 = e2.agent.send(e2.session(), UserInput::text("что в Meetings"), e2.ws(), rec2.sink()).wait();
    assert_eq!(out2.error, None, "{:?}", out2.message.parts);
    assert!(!sage_ai::sanitize::has_protocol_markup(&rec2.text()));
    assert!(!rec2.text().contains("DSML"));
    assert!(!rec2.tool_finished().is_empty(), "DSML leak executed as a real call");
}

/// The whole kit-cloud → `AgentError` table on the mock, DeepSeek and GLM: each HTTP status /
/// transport fault / stream fault lands in its own class, after exactly one request, with no silent
/// local answer (a local provider is present and never called).
#[test]
fn cloud_error_mapping_table() {
    use std::time::Duration;

    use kit_cloud::{CloudClient, CloudEndpoints, StreamTimeouts};
    use sage_ai::{FakeProvider, FakeStep};

    let glm_body = |code: &str, msg: &str| json!({"error": {"code": code, "message": msg}});
    let err = |status: u16| MockReply::error(status);
    let err_body = |status: u16, body: serde_json::Value| MockReply { status: Some(status), body: Some(body), ..Default::default() };
    let sse = |s: &str| MockReply { sse: Some(s.to_string()), ..Default::default() };
    let ds_chunk = |delta: &str| format!(r#"data: {{"id":"x","object":"chat.completion.chunk","choices":[{{"index":0,"delta":{delta},"finish_reason":null}}]}}"#);
    let stall = 3000;
    const BOTH: &[CloudProvider] = &[CloudProvider::DeepSeek, CloudProvider::Glm];
    const DS: &[CloudProvider] = &[CloudProvider::DeepSeek];
    const GLM: &[CloudProvider] = &[CloudProvider::Glm];
    // (key, reply, providers it applies to, expected `AgentError::kind()`; the provider is checked too)
    let cases: Vec<(&str, MockReply, &[CloudProvider], &str)> = vec![
        ("t-401", err(401), BOTH, "cloud_auth"),
        ("t-403", err_body(403, json!({"error": {"message": "Forbidden"}})), BOTH, "cloud_auth"),
        ("t-glm-1001", err_body(401, glm_body("1001", "Authentication parameter not received")), GLM, "cloud_auth"),
        ("t-402", err(402), BOTH, "cloud_quota"),
        ("t-glm-429-1113", err_body(429, glm_body("1113", "Insufficient balance or no resource package")), GLM, "cloud_quota"),
        ("t-429", MockReply { headers: vec![("Retry-After".into(), "2".into())], ..err(429) }, BOTH, "cloud_rate_limited"),
        ("t-glm-429-1305", err_body(429, glm_body("1305", "The service may be temporarily overloaded")), GLM, "cloud_rate_limited"),
        ("t-500", err(500), BOTH, "cloud_server"),
        ("t-502", err_body(502, json!("<html>Bad Gateway</html>")), BOTH, "cloud_server"),
        ("t-503", err(503), BOTH, "cloud_server"),
        ("t-504", err(504), BOTH, "cloud_server"),
        (
            "t-context-400",
            err_body(400, json!({"error": {"message": "This model's maximum context length is 131072 tokens", "type": "invalid_request_error"}})),
            DS,
            "cloud_context_too_long",
        ),
        ("t-glm-1261", err_body(400, glm_body("1261", "Prompt too long")), GLM, "cloud_context_too_long"),
        ("t-glm-abort-context", MockReply::fixture("glm_context_exceeded"), GLM, "cloud_context_too_long"),
        ("t-glm-sensitive", MockReply::fixture("glm_abort_sensitive"), GLM, "cloud_content_filter"),
        ("t-abort-sensitive", MockReply { finish: Some("sensitive".into()), ..MockReply::text("Начало ответа") }, GLM, "cloud_content_filter"),
        ("t-content-filter", MockReply { finish: Some("content_filter".into()), ..MockReply::text("Начало") }, DS, "cloud_content_filter"),
        ("t-glm-abort-network", MockReply { finish: Some("network_error".into()), ..MockReply::text("Начало") }, GLM, "cloud_server"),
        ("t-ds-insufficient", MockReply::fixture("deepseek_insufficient_resource"), DS, "cloud_server"),
        (
            "t-midstream-error",
            sse(&format!(
                "{}\n\n{}\n\ndata: {{\"error\":{{\"message\":\"Internal error\",\"type\":\"server_error\"}}}}\n\n",
                ds_chunk(r#"{"role":"assistant","content":""}"#),
                ds_chunk(r#"{"content":"Частичный"}"#)
            )),
            BOTH,
            "cloud_server",
        ),
        ("t-midstream-ratelimit", MockReply::fixture("deepseek_stream_error"), DS, "cloud_rate_limited"),
        ("t-malformed", sse("data: {\"choices\": [\n\n"), BOTH, "cloud_server"),
        ("t-close", MockReply { close_early: true, chunk_chars: Some(4), ..MockReply::text("Обрыв связи посреди ответа.") }, BOTH, "cloud_unreachable"),
        ("t-timeout-connect", MockReply { delay_ms: stall, ..MockReply::text("late") }, BOTH, "cloud_timeout"),
        ("t-timeout-first", MockReply { first_token_ms: stall, keepalive_ms: Some(50), ..MockReply::text("late") }, BOTH, "cloud_timeout"),
        (
            "t-timeout-idle",
            MockReply { stall_after: Some(2), stall_ms: stall, keepalive_ms: Some(50), chunk_chars: Some(4), ..MockReply::text("Начинаю и замолкаю.") },
            BOTH,
            "cloud_timeout",
        ),
    ];
    let rules = cases.iter().map(|(key, reply, _, _)| MockRule::new(MockWhen { key: Some(key.to_string()), ..Default::default() }, reply.clone())).collect();
    let server = MockServer::start(MockScript::new(rules)).unwrap();
    let timeouts = StreamTimeouts { connect: Duration::from_millis(400), first_token: Duration::from_millis(400), idle: Duration::from_millis(400) };
    let local = Arc::new(FakeProvider::local(vec![FakeStep::text("локальный ответ")]));
    let e = env_with(provider(&server, CloudProvider::DeepSeek, "sk"), Some(local.clone() as Arc<dyn Provider>), |_| {});

    let run = |client: CloudClient, p: CloudProvider, key: &str| -> (AgentError, Vec<AgentEvent>) {
        e.providers.set_current(Arc::new(
            CloudChatProvider::new(client, CloudCredential::new(p, key.to_string()), "mock-model", false).with_timeouts(timeouts),
        ));
        server.clear_requests();
        let rec = Recorder::default();
        let out = e.agent.send(e.session(), UserInput::text("привет"), e.ws(), rec.sink()).wait();
        let err = out.error.unwrap_or_else(|| panic!("{p:?} {key}: no error, text {:?}", out.message.text));
        assert!(!out.message.text.contains("локальный ответ"), "{p:?} {key}: silent local answer");
        (err, rec.events())
    };
    let mut table = Vec::new();
    for (key, _, providers, want) in &cases {
        for &p in providers.iter() {
            let (got, events) = run(server.client(), p, key);
            assert_eq!((got.kind(), got.cloud()), (*want, Some(p)), "{p:?} {key}: {got:?}");
            assert!(matches!(events.last(), Some(AgentEvent::Error(x)) if *x == got), "{p:?} {key}: last event is the error");
            let chat = server.requests().iter().filter(|r| r.endpoint == "chat").count();
            assert_eq!(chat, 1, "{p:?} {key}: exactly one request, no retries");
            table.push(format!("{p:?} {key} → {}", got.kind()));
        }
    }
    // Other 4xx: the provider refused the request; the API's message is the card's «Подробности».
    for &p in BOTH {
        server.set_script(MockScript::new(vec![MockRule::new(
            MockWhen { key: Some("t-404".into()), ..Default::default() },
            err_body(404, json!({"error": {"message": "Model Not Exist", "code": "1211"}})),
        )]));
        let (got, _) = run(server.client(), p, "t-404");
        assert_eq!(got.kind(), "cloud_request", "{p:?} 404");
        assert_eq!(got.cloud(), Some(p));
        assert!(got.detail().is_some_and(|d| d.contains("HTTP 404") && d.contains("Model Not Exist")), "{got:?}");
        assert_eq!(server.requests().iter().filter(|r| r.endpoint == "chat").count(), 1);
    }
    // Transport faults: connection refused (closed port) and DNS failure (`.invalid`, RFC 6761).
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    for base in [format!("http://127.0.0.1:{closed}"), "http://sage-mock-dns-fail.invalid".to_string()] {
        for &p in BOTH {
            let (got, _) = run(CloudClient::with_endpoints(CloudEndpoints::under(&base)), p, "sk");
            assert_eq!(got, AgentError::CloudUnreachable(p), "{p:?} {base}");
        }
    }
    assert_eq!(local.call_count(), 0, "no silent local fallback");
    eprintln!("{}", table.join("\n"));
}

#[test]
fn think_longer_streams_reasoning() {
    let server = MockServer::start(MockScript::default()).unwrap();
    let p = Arc::new(CloudChatProvider::new(server.client(), CloudCredential::new(CloudProvider::DeepSeek, "sk"), "deepseek-flash", true));
    let e = env(p);
    let rec = Recorder::default();
    let out = e.agent.send(e.session(), UserInput::text("подумай"), e.ws(), rec.sink()).wait();
    assert_eq!(out.error, None);
    assert!(rec.events().iter().any(|e| matches!(e, AgentEvent::ReasoningDelta(_))));
    assert!(matches!(&out.message.parts[0], Part::Reasoning { done: true, .. }));
}

/// Mandatory write scenarios through the DeepSeek SSE path: create → rename → move → delete (confirm,
/// declined) with real files, journal entries and undo of the whole answer.
#[test]
fn write_scenarios_on_deepseek_mock() {
    let step = |user: &str, results: usize, reply: MockReply| {
        MockRule::new(MockWhen { last_user_contains: Some(user.into()), tool_results: Some(results), ..Default::default() }, reply)
    };
    let script = MockScript::new(vec![
        step("создай", 0, MockReply::tool_calls(vec![("create_note", json!({ "path": "Projects/Итоги.md", "content": "# Итоги\n" }))])),
        step("создай", 1, MockReply::text("Создал [Итоги](Projects/Итоги.md).")),
        step("переименуй", 0, MockReply::tool_calls(vec![("rename", json!({ "path": "Projects/Итоги.md", "new_name": "Итоги v2" }))])),
        step("переименуй", 1, MockReply::text("Переименовал.")),
        step("перенеси", 0, MockReply::tool_calls(vec![("move", json!({ "path": "Projects/Итоги v2.md", "to_folder": "Work/W" }))])),
        step("перенеси", 1, MockReply::text("Перенёс в Work/W.")),
        step("удали", 0, MockReply::tool_calls(vec![("delete", json!({ "paths": ["Work/W/Итоги v2.md"] }))])),
        step("удали", 1, MockReply::text("Не удаляю.")),
    ]);
    let server = MockServer::start(script).unwrap();
    let e = env(provider(&server, CloudProvider::DeepSeek, "sk-test"));
    let s = e.session();
    let run = |text: &str, approve: bool| e.agent.run_turn_blocking(s, UserInput::text(text), e.ws(), approve, Recorder::default().sink());
    assert_eq!(run("создай заметку Итоги в Projects", true).error, None);
    assert!(e.root.join("Projects/Итоги.md").exists());
    assert_eq!(run("переименуй её в Итоги v2", true).error, None);
    assert!(e.root.join("Projects/Итоги v2.md").exists());
    let moved = run("перенеси её в Work/W", true);
    assert_eq!(moved.error, None);
    assert!(e.root.join("Work/W/Итоги v2.md").exists() && !e.root.join("Projects/Итоги v2.md").exists());
    let del = run("удали её", false);
    assert_eq!(del.error, None);
    assert!(del.message.parts.iter().any(|p| matches!(p, Part::Confirm { .. })));
    assert!(e.root.join("Work/W/Итоги v2.md").exists(), "declined → nothing deleted");
    // Undo the move answer: the note goes back.
    let restored = e.agent.undo_answer(&e.vault, s, moved.message.id).unwrap();
    assert!(!restored.is_empty());
    assert!(e.root.join("Projects/Итоги v2.md").exists());
}

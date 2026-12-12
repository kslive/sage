//! `ModelHost` on a real model (one test function: MLX runs one generation at a time).
//! `KIT_TEST_MODEL_DIR=<snapshot dir> cargo test --release --test host_live -- --ignored --nocapture`
use kit_llm::{
    CallPolicy, ChatMessage, GenFinish, GenRequest, GrammarOpts, HostConfig, ModelHost, ModelSpec, ParseEvent, PathTrie, ToolCall,
    ToolDef,
};
use kit_platform::http::CancelToken;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

fn tools() -> Vec<ToolDef> {
    let mut list = ToolDef::new(
        "list",
        "List a folder of the vault.",
        json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
    );
    list.path_params = vec!["path".into()];
    let mut read = ToolDef::new("read", "Read a note.", json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}));
    read.path_params = vec!["path".into()];
    vec![list, read]
}

fn paths() -> Arc<PathTrie> {
    Arc::new(PathTrie::new(["", "Work/", "Work/W/", "Work/W/Meetings/", "Work/W/Meetings/2026-12-11.md", "Inbox.md"]))
}

fn req(messages: Vec<ChatMessage>, policy: CallPolicy) -> GenRequest {
    GenRequest {
        messages,
        tools: tools(),
        grammar: Some(GrammarOpts { policy, paths: Some(paths()) }),
        max_tokens: 256,
        temperature: 0.0,
        seed: Some(1),
        ..GenRequest::default()
    }
}

fn step(host: &ModelHost, r: GenRequest, cancel: &CancelToken) -> (kit_llm::GenStats, Vec<ToolCall>, String) {
    let (mut calls, mut text) = (Vec::new(), String::new());
    let s = host
        .generate(r, cancel, &mut |e| match e {
            ParseEvent::Call(c) => calls.push(c),
            ParseEvent::Text(t) => text.push_str(&t),
            _ => {}
        })
        .unwrap();
    (s, calls, text)
}

#[test]
#[ignore = "needs KIT_TEST_MODEL_DIR (a downloaded model)"]
fn host_on_a_real_model() {
    let dir = std::path::PathBuf::from(std::env::var("KIT_TEST_MODEL_DIR").expect("KIT_TEST_MODEL_DIR"));
    let spec = ModelSpec { id: "test".into(), dir };
    let host = ModelHost::new(HostConfig { idle_unload: Some(Duration::from_millis(1500)), ..HostConfig::default() });
    host.ensure_loaded(&spec).unwrap();
    let none = CancelToken::new();
    let sys = ChatMessage::system("You are the notes assistant. Use the tools; never invent paths.");
    let user = ChatMessage::user("Что лежит в папке Work/W/Meetings?");

    // Step 1 → a grammar-valid call on an existing path.
    let (s1, calls, _) = step(&host, req(vec![sys.clone(), user.clone()], CallPolicy::Auto), &none);
    assert_eq!(s1.finish, GenFinish::ToolCalls, "{s1:?}");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "list");
    assert!(paths().contains(calls[0].arguments["path"].as_str().unwrap()));

    // Step 2 reuses the prefix: prefill ≤ 30 % of step 1's prompt.
    let msgs2 = vec![sys.clone(), user.clone(), ChatMessage::assistant_calls("", calls.clone()), ChatMessage::tool(&calls[0], "2026-12-11.md")];
    let (s2, _, text) = step(&host, req(msgs2.clone(), CallPolicy::Auto), &none);
    println!("step1 {s1:?}\nstep2 {s2:?}\nanswer {text:?}");
    assert!(s2.reused_tokens > 0, "{s2:?}");
    assert!(s2.prefill_tokens * 100 <= s1.prompt_tokens * 30, "step 2 prefill {} vs step 1 prompt {}", s2.prefill_tokens, s1.prompt_tokens);
    assert!(!text.contains("<tool_call>") && !text.contains("<function="));

    // CallPolicy::None → text only; Required → a call.
    let (_, calls_none, _) = step(&host, req(vec![sys.clone(), user.clone()], CallPolicy::None), &none);
    assert!(calls_none.is_empty());
    let (_, calls_req, _) = step(&host, req(vec![sys.clone(), ChatMessage::user("Привет!")], CallPolicy::Required), &none);
    assert_eq!(calls_req.len(), 1);

    // Cancel mid-decode → Cancelled; the host stays usable and resident.
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let mut n = 0;
    let s = host
        .generate(
            GenRequest { messages: vec![ChatMessage::user("Напиши длинный рассказ про осень.")], tools: vec![], grammar: None, max_tokens: 500, ..GenRequest::default() },
            &cancel,
            &mut |_| {
                n += 1;
                if n == 5 {
                    c2.cancel();
                }
            },
        )
        .unwrap();
    assert_eq!(s.finish, GenFinish::Cancelled);
    assert!(host.loaded().is_some());
    let (s3, _, _) = step(&host, req(msgs2, CallPolicy::Auto), &none);
    assert!(s3.generated_tokens > 0);

    // Idle unload, reload, memory pressure.
    std::thread::sleep(Duration::from_millis(2600));
    assert!(host.loaded().is_none(), "not unloaded after the idle timeout");
    host.ensure_loaded(&spec).unwrap();
    assert!(host.loaded().is_some());
    host.handle_memory_pressure();
    assert!(host.loaded().is_none(), "not unloaded on memory pressure");
}

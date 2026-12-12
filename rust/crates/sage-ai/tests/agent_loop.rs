//! Agent loop over the real internal MCP tool layer with `FakeProvider` (WORK.md W08 acceptance).

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Recorder, env, env_with};
use sage_ai::{
    AgentError, AgentEvent, Attachment, Caps, ChangeState, FakeProvider, FakeStep, Mention, MsgRole, Part, Provider,
    ProviderEvent, Role, StepStatus, ToolCall, ToolChoice, UserInput,
};
use sage_vault::RelPath;
use serde_json::json;

fn text_when_no_tools(req: &sage_ai::ProviderRequest) -> Option<FakeStep> {
    (req.tool_choice == ToolChoice::None).then(|| FakeStep::text("Итог."))
}

#[test]
fn plain_answer_streams_and_persists() {
    let p = Arc::new(FakeProvider::cloud(vec![FakeStep {
        events: vec![ProviderEvent::Text("При".into()), ProviderEvent::Text("вет!".into())],
        ..Default::default()
    }]));
    let e = env(p.clone());
    let s = e.session();
    let rec = Recorder::default();
    let out = e.agent.send(s, UserInput::text("привет"), e.ws(), rec.sink()).wait();
    assert_eq!(out.error, None);
    assert_eq!(rec.events()[0], AgentEvent::Thinking);
    assert_eq!(rec.text(), "Привет!");
    assert!(matches!(rec.events().last(), Some(AgentEvent::Done { .. })));
    e.agent.sessions().flush();
    let saved = e.agent.sessions().load(s).unwrap();
    assert_eq!(saved.title, "привет");
    assert_eq!(saved.messages.len(), 2);
    assert_eq!(saved.messages[1].text, "Привет!");
    assert_eq!(saved.messages[1].engine.as_ref().unwrap().display, "DeepSeek · fake");
    // Real multi-turn request: system + user, tools offered.
    let req = &p.requests()[0];
    assert_eq!(req.messages[0].role, MsgRole::System);
    assert!(req.messages[0].content.contains("<workspace"), "workspace block injected");
    assert_eq!(req.messages.last().unwrap().content, "привет");
    assert!(req.tools.iter().any(|t| t.name == "list"));
}

#[test]
fn empty_output_gets_forced_answer_then_typed_error() {
    // 1st step: nothing; forced step: nothing → EmptyAnswer (never silent).
    let p = Arc::new(FakeProvider::cloud(vec![FakeStep::default(), FakeStep::default()]));
    let e = env(p.clone());
    let out = e.agent.send(e.session(), UserInput::text("?"), e.ws(), Recorder::default().sink()).wait();
    assert_eq!(out.error, Some(AgentError::EmptyAnswer));
    assert_eq!(p.requests()[1].tool_choice, ToolChoice::None);
    assert!(matches!(out.message.parts.last(), Some(Part::Error { .. })));
}

#[test]
fn tool_budget_caps_calls_at_16_and_answers() {
    let n = Arc::new(Mutex::new(0u32));
    let n2 = n.clone();
    let p = Arc::new(FakeProvider::from_fn(FakeProvider::engine_ref(sage_ai::AiEngine::DeepSeek), FakeProvider::cloud_caps(), move |req, i| {
        if let Some(s) = text_when_no_tools(req) {
            return s;
        }
        *n2.lock().unwrap() += 1;
        // A different path every time (no cache hits): Projects, Work, …
        let path = ["Projects", "Work", "Work/W", "Work/U", "Projects/Archive", "Work/W/Meetings"][i % 6];
        FakeStep::call(&format!("c{i}"), "list", json!({ "path": path, "offset": i }))
    }));
    let e = env(p.clone());
    let rec = Recorder::default();
    let out = e.agent.send(e.session(), UserInput::text("обойди всё"), e.ws(), rec.sink()).wait();
    assert_eq!(out.error, None, "{:?}", out.message.parts.last());
    let calls = rec.events().iter().filter(|e| matches!(e, AgentEvent::ToolStarted { .. })).count();
    assert_eq!(calls, 16);
    assert_eq!(out.message.text, "Итог.");
    assert!(matches!(rec.events().last(), Some(AgentEvent::Done { stats, .. }) if stats.tool_calls == 16));
}

#[test]
fn repeated_identical_call_is_cached_with_hint() {
    let call = || FakeStep::call("x", "list", json!({ "path": "Work/W/Meetings" }));
    let p = Arc::new(FakeProvider::cloud(vec![call(), call(), FakeStep::text("ok")]));
    let e = env(p.clone());
    let rec = Recorder::default();
    e.agent.send(e.session(), UserInput::text("что в Meetings"), e.ws(), rec.sink()).wait();
    let fin = rec.tool_finished();
    assert_eq!(fin.len(), 2);
    assert!(matches!(&fin[0], AgentEvent::ToolFinished { cached: false, .. }));
    assert!(matches!(&fin[1], AgentEvent::ToolFinished { cached: true, .. }));
    // Distinct call ids even though the model reused "x".
    let reqs = p.requests();
    let last = &reqs[2].messages;
    let ids: Vec<_> = last.iter().filter(|m| m.role == MsgRole::Tool).map(|m| m.tool_call_id.clone().unwrap()).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
}

#[test]
fn schema_failure_gets_one_repair_then_forced_answer() {
    let bad = || FakeStep::call("b", "read", json!({ "nonsense": true }));
    let p = Arc::new(FakeProvider::from_fn(FakeProvider::engine_ref(sage_ai::AiEngine::DeepSeek), FakeProvider::cloud_caps(), move |req, _| {
        text_when_no_tools(req).unwrap_or_else(bad)
    }));
    let e = env(p.clone());
    let rec = Recorder::default();
    let out = e.agent.send(e.session(), UserInput::text("прочитай"), e.ws(), rec.sink()).wait();
    assert_eq!(out.error, None);
    assert_eq!(out.message.text, "Итог.");
    let reqs = p.requests();
    assert_eq!(reqs.len(), 3, "bad call, one repair, forced answer");
    // The model saw the schema hint in the tool result.
    let tool_msg = reqs[1].messages.iter().rev().find(|m| m.role == MsgRole::Tool).unwrap();
    assert!(tool_msg.content.to_lowercase().contains("path"), "{}", tool_msg.content);
    assert_eq!(reqs[2].tool_choice, ToolChoice::None);
}

#[test]
fn cancel_mid_stream_keeps_partial_and_never_falls_back() {
    let slow = FakeProvider::cloud(vec![FakeStep {
        events: (0..50).map(|i| ProviderEvent::Text(format!("слово{i} "))).collect(),
        delay_ms: Some(20),
        ..Default::default()
    }]);
    let local = Arc::new(FakeProvider::local(vec![FakeStep::text("локально")]));
    let e = env_with(Arc::new(slow), Some(local.clone()), |_| {});
    let s = e.session();
    let rec = Recorder::default();
    let h = e.agent.send(s, UserInput::text("длинный ответ"), e.ws(), rec.sink());
    let t = Instant::now();
    while !rec.text().contains("слово2") {
        assert!(t.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    h.cancel();
    let out = h.wait();
    assert_eq!(out.error, Some(AgentError::Cancelled));
    assert!(out.message.text.starts_with("слово0"));
    h.answer_locally(); // not a cloud error → no-op
    assert_eq!(local.call_count(), 0, "cancel never falls back to local");
    e.agent.sessions().flush();
    let saved = e.agent.sessions().load(s).unwrap();
    assert!(matches!(saved.messages[1].parts.last(), Some(Part::Error { error: AgentError::Cancelled, .. })));
}

#[test]
fn cloud_error_then_answer_locally() {
    let cloud = Arc::new(FakeProvider::load(&fixtures().join("provider-scripts/cloud-timeout.json")).unwrap());
    let local = Arc::new(FakeProvider::local(vec![FakeStep::text("Отвечаю локально.")]));
    let e = env_with(cloud, Some(local.clone()), |_| {});
    let s = e.session();
    let rec = Recorder::default();
    let h = e.agent.send(s, UserInput::text("что нового"), e.ws(), rec.sink());
    let out = h.wait();
    assert_eq!(out.error, Some(AgentError::CloudTimeout(kit_cloud::CloudProvider::Glm)));
    assert_eq!(local.call_count(), 0, "no automatic fallback");
    h.answer_locally();
    let out2 = h.wait();
    assert_eq!(out2.error, None);
    assert_eq!(out2.message.text, "Отвечаю локально.");
    assert_eq!(out2.message.engine.as_ref().unwrap().engine, sage_ai::AiEngine::Local);
    assert_eq!(out2.message.instead_of.as_ref().unwrap().engine, sage_ai::AiEngine::Glm);
    e.agent.sessions().flush();
    let saved = e.agent.sessions().load(s).unwrap();
    assert_eq!(saved.messages.len(), 2, "error answer replaced by the local one");
}

#[test]
fn engine_switch_applies_to_next_turn() {
    let a = Arc::new(FakeProvider::cloud(vec![FakeStep { events: vec![ProviderEvent::Text("A".into())], delay_ms: Some(150), ..Default::default() }]));
    let b: Arc<dyn Provider> = Arc::new(FakeProvider::local(vec![FakeStep::text("B")]));
    let e = env(a.clone());
    let s = e.session();
    let h = e.agent.send(s, UserInput::text("1"), e.ws(), Recorder::default().sink());
    std::thread::sleep(Duration::from_millis(30));
    e.providers.set_current(b); // mid-stream switch
    let out = h.wait();
    assert_eq!(out.message.text, "A");
    assert_eq!(out.message.engine.unwrap().engine, sage_ai::AiEngine::DeepSeek);
    let out2 = e.agent.send(s, UserInput::text("2"), e.ws(), Recorder::default().sink()).wait();
    assert_eq!(out2.message.text, "B");
    assert_eq!(out2.message.engine.unwrap().engine, sage_ai::AiEngine::Local);
}

#[test]
fn follow_ups_see_previous_tool_exchange() {
    let p = Arc::new(FakeProvider::cloud(vec![
        FakeStep::call("c1", "list", json!({ "path": "Work/W/Meetings" })),
        FakeStep::text("Там две папки."),
        FakeStep::text("Во второй — одна заметка."),
    ]));
    let e = env(p.clone());
    let s = e.session();
    e.agent.send(s, UserInput::text("что в Work/W/Meetings"), e.ws(), Recorder::default().sink()).wait();
    e.agent.send(s, UserInput::text("а во второй?"), e.ws(), Recorder::default().sink()).wait();
    let req = &p.requests()[2];
    let roles: Vec<MsgRole> = req.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![MsgRole::System, MsgRole::User, MsgRole::Assistant, MsgRole::Tool, MsgRole::Assistant, MsgRole::User]
    );
    assert!(req.messages[3].content.contains("10.12.2026"), "listing kept for the follow-up");
    assert_eq!(req.messages[5].content, "а во второй?");
}

#[test]
fn compaction_at_80_percent_inserts_summary() {
    let caps = Caps { context_tokens: 9000, ..FakeProvider::cloud_caps() };
    let p = Arc::new(
        FakeProvider::from_fn(FakeProvider::engine_ref(sage_ai::AiEngine::DeepSeek), caps, |req, _| {
            if req.tools.is_empty() {
                FakeStep::text("• Обсудили бюджет\n• Решили перенести")
            } else {
                FakeStep::text("ответ")
            }
        }),
    );
    let e = env_with(p.clone(), None, |c| c.max_tokens = 1000);
    let s = e.session();
    for i in 0..12 {
        let mut u = sage_ai::Message::user(format!("вопрос {i} {}", "текст ".repeat(120)), vec![]);
        u.created_at = chrono::Utc::now();
        e.agent.sessions().append(s, u).unwrap();
        let mut a = sage_ai::Message::assistant();
        a.text = format!("ответ {i} {}", "слово ".repeat(120));
        e.agent.sessions().append(s, a).unwrap();
    }
    let rec = Recorder::default();
    let out = e.agent.send(s, UserInput::text("ещё"), e.ws(), rec.sink()).wait();
    assert_eq!(out.error, None);
    let compacted = rec.events().iter().find_map(|e| match e {
        AgentEvent::Compacted { compacted, .. } => Some(*compacted),
        _ => None,
    });
    let n = compacted.expect("compaction ran");
    assert!((2..24).contains(&n));
    assert!(matches!(&out.message.parts[0], Part::Summary { .. }));
    let main_req = p.requests().into_iter().find(|r| !r.tools.is_empty()).unwrap();
    assert!(main_req.messages[0].content.contains("Обсудили бюджет"));
    assert!(!main_req.messages.iter().any(|m| m.content.starts_with("вопрос 0 ")));
    // Next turn uses the stored summary boundary.
    let out2 = e.agent.send(s, UserInput::text("и ещё"), e.ws(), Recorder::default().sink()).wait();
    assert_eq!(out2.error, None);
}

#[test]
fn mention_attachment_is_prerun_as_tool_result() {
    let p = Arc::new(FakeProvider::cloud(vec![FakeStep::text("Заметка про молоко.")]));
    let e = env(p.clone());
    let input = UserInput {
        text: "о чём это?".into(),
        attachments: vec![Attachment::Mention { mention: Mention::Note(RelPath::new("Inbox.md").unwrap()) }],
    };
    let rec = Recorder::default();
    e.agent.send(e.session(), input, e.ws(), rec.sink()).wait();
    let req = &p.requests()[0];
    let n = req.messages.len();
    assert_eq!(req.messages[n - 2].role, MsgRole::Assistant);
    assert_eq!(req.messages[n - 2].tool_calls[0].name, "read");
    assert!(req.messages[n - 1].content.contains("молоко"));
    assert!(rec.events().iter().any(|e| matches!(e, AgentEvent::ToolStarted { prerun: true, .. })));
}

#[test]
fn here_filters_a_vault_wide_chat_and_tree_links_use_full_paths() {
    let p = Arc::new(FakeProvider::local(vec![]));
    let e = env(p.clone());
    let mut ws = e.ws();
    ws.cwd = RelPath::new("Work/W/Meetings").unwrap();
    let out = e.agent.send(e.session(), UserInput::text("Найди здесь встречи, где обсуждали бюджет в декабре"),
        ws.clone(), Recorder::default().sink()).wait();
    assert_eq!(out.error, None);
    assert!(out.message.text.contains("Work/W/Meetings/11.12.2026/Синк.md"), "{}", out.message.text);
    assert!(!out.message.text.contains("Ideas"));
    let out = e.agent.send(e.session(), UserInput::text("Покажи дерево Work на два уровня"),
        ws, Recorder::default().sink()).wait();
    assert_eq!(out.error, None);
    for path in ["Work/U/Meetings/", "Work/W/Meetings/", "Work/W/Technostream/"] {
        assert!(out.message.text.contains(path), "{}", out.message.text);
    }
    assert!(!out.message.text.contains("11.12.2026"));
    assert_eq!(p.call_count(), 0);
}

#[test]
fn next_page_is_bound_to_the_original_folder() {
    let p = Arc::new(FakeProvider::local(vec![FakeStep::text("No.")]));
    let e = env(p.clone());
    for i in 0..24 {
        common::write(&e.root, &format!("Archive2025/Day{i:02}.md"), "# Log");
    }
    e.vault.refresh();
    let id = e.session();
    let mut seen = std::collections::BTreeSet::new();
    for (q, offset) in [("Что в папке Archive2025?",0),("ещё",10),("покажи еще",20)] {
        let out=e.agent.send(id,UserInput::text(q),e.ws_in("Projects"),Recorder::default().sink()).wait();
        assert_eq!(out.error,None);
        assert_eq!(p.call_count(),0,"{q}");
        let call=&out.message.wire[0].tool_calls[0];
        assert_eq!(call.args["path"],"Archive2025");
        assert_eq!(call.args["offset"].as_i64().unwrap_or(0),offset);
        for i in 0..24 {
            if out.message.text.contains(&format!("Archive2025/Day{i:02}.md")) {
                assert!(seen.insert(i),"duplicate entry on {q}");
            }
        }
    }
    assert_eq!(seen.len(),24);
}

#[test]
fn local_delete_never_guesses_an_ambiguous_leaf() {
    let p = Arc::new(FakeProvider::local(vec![FakeStep::text("No.")]));
    let e = env(p.clone());
    for path in ["Work/W/Draft.md", "Work/U/Draft.md"] {
        common::write(&e.root, path, "# Draft");
    }
    e.vault.refresh();
    let out = e.agent.send(e.session(),UserInput::text("Delete the note Draft"),e.ws(),Recorder::default().sink()).wait();
    assert_eq!(p.call_count(),0);
    for path in ["Work/W/Draft.md", "Work/U/Draft.md"] {
        assert!(out.message.text.contains(path) && e.root.join(path).exists(),"{}",out.message.text);
    }
    assert!(!out.message.parts.iter().any(|p|matches!(p, Part::Confirm {..})));
}

#[test]
fn protected_file_destinations_are_never_shortened_or_retried() {
    for local in [true, false] {
        let p = Arc::new(if local { FakeProvider::local(vec![]) } else { FakeProvider::cloud(vec![]) });
        let e = env(p.clone());
        for q in [
            "Запиши в .config/prefs.md пустой объект",
            "Write to «Projects/.internal/Private.md» please",
            "Сохрани в файл «../out.md»",
            "Save to %2ehidden/settings.md this paragraph",
            "Append to Projects/sheet.csv",
            "Создай файл assets/index.md",
        ] {
            let out = e.agent.send(e.session(), UserInput::text(q), e.ws_in("Projects"), Recorder::default().sink()).wait();
            assert_eq!(out.error, None, "{q}");
            assert!(!out.message.text.is_empty() && out.message.applied_changes().next().is_none(), "{q}");
            assert_eq!(p.call_count(), 0, "{q}");
        }
    }
}

#[test]
fn resolved_paths_round_trip_through_mcp_exactly_once() {
    let p = Arc::new(FakeProvider::local(vec![]));
    let e = env(p.clone());
    for dir in ["A%20B", "A B", "C%20D", "C D"] {
        common::write(&e.root, &format!("{dir}/keep.md"), dir);
    }
    e.vault.refresh();
    for q in [
        "Создай здесь заметку «Test» с текстом «.hidden/config.yaml»",
        "Move A%2520B/Test.md to «C%2520D»",
        "Создай в / заметку «Root» с текстом «test»",
    ] {
        let out = e.agent.send(e.session(), UserInput::text(q), e.ws_in("A%20B"), Recorder::default().sink()).wait();
        assert_eq!(out.message.applied_changes().count(), 1, "{q} — {}", out.message.text);
    }
    assert_eq!(e.read("C%20D/Test.md"), ".hidden/config.yaml\n");
    for dir in ["C D", "A B", "A%20B"] {
        assert!(!e.root.join(dir).join("Test.md").exists());
    }
    assert_eq!(e.read("Root.md"), "test\n");
    assert_eq!(p.call_count(), 0);
}

#[test]
fn local_literal_actions_keep_paths_and_contents() {
    let p = Arc::new(FakeProvider::local(vec![FakeStep::text("Нужно уточнение.")]));
    let e = env(p.clone());
    let mut ws = e.ws_in("Projects");
    ws.current_note = Some(RelPath::new("Projects/Ideas.md").unwrap());
    let before = e.read("Projects/Ideas.md");
    for (q, tool) in [
        ("Создай здесь заметку «График 3» с текстом: Завтра в 15.30.", "create_note"),
        ("Create a note named New books here with two items: A, B", "create_note"),
        ("Создай папку Later внутри Projects", "create_folder"),
        ("Переименуй заметку «График 3» в «План 4»", "rename"),
        ("Перенеси заметку «План 4» из Projects в папку Projects/Later", "move"),
        ("Добавь в конец этой заметки строку: «5| тест»", "append"),
        ("Добавь тег plan к заметке Projects/Later/План 4.md", "add_tag"),
    ] {
        let out=e.agent.send(e.session(),UserInput::text(q),ws.clone(),Recorder::default().sink()).wait();
        assert_eq!(out.error,None,"{q}");
        assert_eq!(out.message.wire[0].tool_calls[0].name,tool,"{q}");
        assert_eq!(out.message.applied_changes().count(),1,"{q}: {}",out.message.text);
    }
    let note = e.read("Projects/Later/План 4.md");
    assert_eq!(e.read("Projects/New books.md"),"- A\n- B\n");
    assert!(note.contains("Завтра в 15.30.") && note.contains("plan"));
    assert_eq!(e.read("Projects/Ideas.md"),format!("{before}\n5| тест\n"));
    assert_eq!(p.call_count(),0);
    ws.writes_enabled=false;
    let out = e.agent.send(e.session(),UserInput::text("Создай здесь заметку «Нет» с текстом «нет»"),ws.clone(),Recorder::default().sink()).wait();
    assert!(out.message.applied_changes().next().is_none() && !e.root.join("Projects/Нет.md").exists());
    assert!(out.message.text.contains("выключено"));
    let out = e.agent.send(e.session(),UserInput::text("Переименуй заметку Ideas в Draft, если она пустая."),ws,Recorder::default().sink()).wait();
    assert_eq!(p.call_count(),1);
    assert!(out.message.applied_changes().next().is_none());
}

#[test]
fn informal_questions_use_the_open_file_and_real_sibling_names() {
    let p = Arc::new(FakeProvider::local(vec![FakeStep::text("На встрече обсудили бюджет.")]));
    let e = env(p.clone());
    let folder = "Work/W/Meetings/11.12.2026";
    let mut ws = e.ws_in(folder);
    ws.current_note = Some(RelPath::new(&format!("{folder}/Синк.md")).unwrap());
    let answer = e.agent.send(e.session(), UserInput::text("о чем тут"), ws, Recorder::default().sink()).wait();
    assert_eq!(answer.error, None);
    assert_eq!(p.call_count(), 1);
    let req = &p.requests()[0];
    assert_eq!(req.tool_choice, ToolChoice::None);
    assert!(req.tools.is_empty());
    assert_eq!(req.messages.last().unwrap().role, MsgRole::User);
    let call = &req.messages[req.messages.len() - 3].tool_calls[0];
    assert_eq!(call.name, "read");
    assert_eq!(call.args["path"], format!("{folder}/Синк.md"));
    let read = &req.messages[req.messages.len() - 2].content;
    assert!(!read.contains("[Sage]"));
    assert!(read.contains("Обсудили бюджет.") && !read.contains("Что улучшить."), "{read}");
    for (q, base, expected, excluded) in [
        ("Покажи, пожалуйста, что внутри Meetings", "Work/W", "Заметки", "Work/U/"),
        ("What’s inside Meetings?", "Work/U", "11.12.2026", "Work/W/"),
    ] {
        let mut ws = e.ws();
        ws.cwd = RelPath::new(base).unwrap();
        let out = e.agent.send(e.session(), UserInput::text(q), ws, Recorder::default().sink()).wait();
        assert_eq!(out.error, None);
        assert_eq!(out.message.wire[0].tool_calls[0].name, "list");
        let text = out.message.text;
        assert!(text.contains(expected) && text.contains(base) && !text.contains(excluded), "{text}");
    }
    let out = e.agent.send(e.session(), UserInput::text("Что внутри Meetings?"), e.ws(), Recorder::default().sink()).wait();
    assert!(out.message.text.contains("Work/W/Meetings") && out.message.text.contains("Work/U/Meetings"));
    assert_eq!(p.call_count(), 1, "only the summary needs generative text");
}

#[test]
fn informal_summary_stops_on_empty_notes_and_allows_paging_on_long_ones() {
    let p = Arc::new(FakeProvider::local(vec![FakeStep::text("Обсуждение комитета.")]));
    let e = env(p.clone());
    common::write(&e.root, "Inbox.md", "");
    let mut ws = e.ws();
    ws.current_note = Some(RelPath::new("Inbox.md").unwrap());
    let empty = e.agent.send(e.session(), UserInput::text("о чём тут?"), ws.clone(), Recorder::default().sink()).wait();
    assert_eq!(empty.error, None);
    assert!(empty.message.text.contains("пуста"), "{}", empty.message.text);
    assert_eq!(p.call_count(), 0);

    ws.current_note = Some(RelPath::new("Work/W/Technostream/Комитет.md").unwrap());
    let long = e.agent.send(e.session(), UserInput::text("о чем тут"), ws, Recorder::default().sink()).wait();
    assert_eq!(long.error, None);
    assert_eq!(p.call_count(), 1);
    let req = &p.requests()[0];
    assert_eq!(req.tool_choice, ToolChoice::Auto);
    assert!(req.tools.iter().any(|d| d.name == "read"));
    assert!(!req.tools.iter().any(|d| matches!(d.name.as_str(), "edit" | "delete" | "move")));
    assert!(req.messages.iter().any(|m| m.role == MsgRole::Tool && m.content.contains("offset_line")));
    assert_eq!(e.read("Work/W/Technostream/Комитет.md"), common::long_note());
}

#[test]
fn small_model_folder_question_is_prerouted() {
    let p = Arc::new(FakeProvider::local(vec![FakeStep::text("В Work/W/Meetings: 2 папки и 1 заметка.")]));
    let e = env(p.clone());
    let out = e.agent.send(e.session(), UserInput::text("что лежит в папке Work/W/Meetings"), e.ws(), Recorder::default().sink()).wait();
    assert_eq!(out.error, None);
    assert_eq!(p.call_count(), 0, "a literal listing does not retype filenames through the model");
    for child in ["10.12.2026", "11.12.2026", "Заметки"] {
        assert!(out.message.text.contains(child), "missing {child} in {}", out.message.text);
    }
    assert!(!out.message.text.contains("Стендап"));
    assert!(out.message.text.contains("Work/W/Meetings/"));
    assert_eq!(out.message.wire[0].tool_calls[0].name, "list");
    // For analysis the provider still receives the full list and its own read-only tool subset.
    let task = "что лежит в папке Work/W/Meetings? Сравни результаты";
    let out = e.agent.send(e.session(), UserInput::text(task), e.ws(), Recorder::default().sink()).wait();
    assert_eq!(out.error, None);
    assert_eq!(p.call_count(), 1);
    let req = &p.requests()[0];
    let calls = &req.messages.iter().rev().find(|m| !m.tool_calls.is_empty()).unwrap().tool_calls;
    assert_eq!(calls[0].name, "list");
    let result = &req.messages.last().unwrap().content;
    for child in ["10.12.2026", "11.12.2026", "Заметки"] {
        assert!(result.contains(child), "{child} in {result}");
    }
    assert!(!result.contains("Стендап"), "only Work/W/Meetings, not Work/U");
    // Per-step subset: no write tools for a read question.
    assert!(!req.tools.iter().any(|t| t.name == "delete" || t.name == "edit"));
    // Few-shot exchanges in native messages, short system prompt.
    assert!(req.messages.iter().any(|m| m.content.starts_with("(example)")));
}

#[test]
fn edit_long_note_keeps_tail_and_undo_restores_bytes() {
    let before = common::long_note();
    let p = Arc::new(FakeProvider::cloud(vec![
        FakeStep::call("r", "read", json!({ "path": "Work/W/Technostream/Комитет.md", "offset_line": 1, "limit_lines": 20 })),
        FakeStep::call("e", "edit", json!({ "path": "Work/W/Technostream/Комитет.md", "edits": [{ "old": "Строка 7: обсуждение", "new": "Строка 7: РЕШЕНО" }] })),
        FakeStep::text("Поправил строку 7."),
    ]));
    let e = env(p);
    let s = e.session();
    let rec = Recorder::default();
    let out = e.agent.send(s, UserInput::text("поправь строку 7"), e.ws(), rec.sink()).wait();
    assert_eq!(out.error, None);
    let after = e.read("Work/W/Technostream/Комитет.md");
    assert!(after.contains("Строка 7: РЕШЕНО"));
    assert!(after.ends_with("ХВОСТ-ЗАМЕТКИ-НЕ-ТРОГАТЬ\n"));
    assert_eq!(after.len(), before.len() + "РЕШЕНО".len() - "обсуждение".len());
    let change = out.message.parts.iter().find_map(|p| match p {
        Part::Change { change, state: ChangeState::Applied } => Some(change.clone()),
        _ => None,
    });
    let change = change.expect("change card");
    assert!(change.diff.as_ref().is_some_and(|d| d.added == 1 && d.removed == 1));
    match rec.events().last() {
        Some(AgentEvent::Done { changes, turn, .. }) => {
            assert_eq!(changes.len(), 1);
            let restored = e.agent.undo_turns(&e.vault, std::slice::from_ref(turn)).unwrap();
            assert_eq!(restored.len(), 1);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(e.read("Work/W/Technostream/Комитет.md"), before, "undo restores bytes exactly");
}

#[test]
fn delete_needs_confirmation_and_decline_changes_nothing() {
    let p = Arc::new(FakeProvider::load(&fixtures().join("provider-scripts/delete-confirm.json")).unwrap().with_delay(Duration::ZERO));
    let e = env(p.clone());
    let rec = Recorder::default();
    let h = e.agent.send(e.session(), UserInput::text("удали Inbox"), e.ws(), rec.sink());
    let t = Instant::now();
    let id = loop {
        if let Some(id) = rec.events().iter().find_map(|e| match e {
            AgentEvent::ConfirmRequired { id, op } => {
                assert_eq!(op.paths, vec![RelPath::new("Inbox.md").unwrap()]);
                Some(id.clone())
            }
            _ => None,
        }) {
            break id;
        }
        assert!(t.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(e.root.join("Inbox.md").exists(), "nothing deleted before approval");
    h.confirm(&id, false);
    let out = h.wait();
    assert_eq!(out.error, None);
    assert!(e.root.join("Inbox.md").exists());
    assert!(rec.events().contains(&AgentEvent::ConfirmResolved { id, approved: false }));
    assert_eq!(p.requests().len(), 1, "declining must stop the turn before another call can run");
    let tool_msg = &out.message.wire.last().unwrap().content;
    assert!(tool_msg.contains("declined"));
    assert!(out.message.text.contains("отменено"));
    assert!(out.message.parts.iter().any(|p| matches!(p, Part::Step { status: StepStatus::Failed, .. })));
}

#[test]
fn folder_move_confirmed_applies() {
    let p = Arc::new(FakeProvider::cloud(vec![
        FakeStep::call("m", "move", json!({ "path": "Projects/Archive", "to_folder": "Work" })),
        FakeStep::text("Перенёс."),
    ]));
    let e = env(p);
    let out = e.agent.run_turn_blocking(e.session(), UserInput::text("перенеси Archive в Work"), e.ws(), true, Recorder::default().sink());
    assert_eq!(out.error, None, "{:?}", out.message.parts);
    assert!(e.root.join("Work/Archive/Old.md").exists());
    assert!(!e.root.join("Projects/Archive").exists());
}

#[test]
fn regenerate_and_edit_resend_truncate_and_offer_undo() {
    let p = Arc::new(FakeProvider::cloud(vec![
        FakeStep::call("c", "create_note", json!({ "path": "Projects/Новая.md", "content": "# Новая\n" })),
        FakeStep::text("Создал."),
        FakeStep::text("Второй ответ."),
        FakeStep::text("Третий ответ."),
    ]));
    let e = env(p);
    let s = e.session();
    e.agent.send(s, UserInput::text("создай заметку Новая"), e.ws(), Recorder::default().sink()).wait();
    let first_user = e.agent.sessions().load(s).unwrap().messages[0].id;
    let turns = e.agent.changes_after(s, first_user);
    assert_eq!(turns.len(), 1, "the answer that created a note is offered for undo");
    let out = e.agent.regenerate(s, None, e.ws(), Recorder::default().sink()).wait();
    assert_eq!(out.message.text, "Второй ответ.");
    let sess = e.agent.sessions().load(s).unwrap();
    assert_eq!(sess.messages.len(), 2);
    assert_eq!(sess.messages[1].text, "Второй ответ.");
    let out = e.agent.edit_and_resend(s, first_user, "другой вопрос".into(), e.ws(), Recorder::default().sink()).wait();
    assert_eq!(out.message.text, "Третий ответ.");
    let sess = e.agent.sessions().load(s).unwrap();
    assert_eq!(sess.messages.len(), 2);
    assert_eq!(sess.messages[0].text, "другой вопрос");
    assert_eq!(sess.messages[0].role, Role::User);
}

#[test]
fn sanitizer_applies_to_streamed_text() {
    let p = Arc::new(FakeProvider::load(&fixtures().join("provider-scripts/protocol-leak.json")).unwrap().with_delay(Duration::ZERO));
    let e = env(p);
    let rec = Recorder::default();
    let out = e.agent.send(e.session(), UserInput::text("?"), e.ws(), rec.sink()).wait();
    assert_eq!(out.message.text, "Ответ: папка пуста.");
    assert!(!sage_ai::sanitize::has_protocol_markup(&rec.text()));
}

#[test]
fn malformed_call_gets_one_repair() {
    let p = Arc::new(FakeProvider::cloud(vec![
        FakeStep { events: vec![ProviderEvent::Malformed("edit: invalid JSON".into())], ..Default::default() },
        FakeStep::call("l", "list", json!({})),
        FakeStep::text("Готово."),
    ]));
    let e = env(p.clone());
    let out = e.agent.send(e.session(), UserInput::text("?"), e.ws(), Recorder::default().sink()).wait();
    assert_eq!(out.error, None);
    assert!(p.requests()[1].messages.last().unwrap().content.contains("could not be parsed"));
}

#[test]
fn task_events_follow_the_turn() {
    let p = Arc::new(FakeProvider::cloud(vec![FakeStep::text("ok")]));
    let e = env(p);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    let _sub = e.agent.subscribe_tasks(Arc::new(move |t| s2.lock().unwrap().push(t.clone())));
    e.agent.send(e.session(), UserInput::text("hi"), e.ws(), Recorder::default().sink()).wait();
    let v = seen.lock().unwrap().clone();
    assert!(matches!(&v[0], sage_ai::TaskEvent::Started { key, .. } if key.raw() == "vault"));
    assert!(matches!(&v[1], sage_ai::TaskEvent::Finished(k) if k.raw() == "vault"));
}

#[test]
fn inline_action_streams_without_tools() {
    let p = Arc::new(FakeProvider::cloud(vec![FakeStep::text("Короткое резюме."), FakeStep::default()]));
    let e = env(p.clone());
    let doc = sage_ai::InlineDoc { document: "Длинный текст".into(), path: "Inbox.md".into(), ..Default::default() };
    let out = e.agent.inline(sage_ai::InlineAction::Summary, doc.clone(), Recorder::default().sink()).wait();
    assert_eq!(out.error, None);
    assert_eq!(out.message.text, "Короткое резюме.");
    assert!(p.requests()[0].tools.is_empty());
    // `.answer` modes: empty → typed error.
    let out = e.agent.inline(sage_ai::InlineAction::Ask, doc, Recorder::default().sink()).wait();
    assert_eq!(out.error, Some(AgentError::EmptyAnswer));
}

#[test]
fn git_commit_per_answer_that_changed_notes() {
    let p = Arc::new(FakeProvider::cloud(vec![
        FakeStep::call("a", "append", json!({ "path": "Inbox.md", "content": "- сыр" })),
        FakeStep::text("Добавил."),
    ]));
    let e = env(p);
    let git = |args: &[&str]| {
        let o = std::process::Command::new("git").args(args).current_dir(&e.root).env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    git(&["init", "-q"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]);
    let ws = sage_ai::WorkspaceState { git_commit: true, ..e.ws() };
    let rec = Recorder::default();
    let out = e.agent.send(e.session(), UserInput::text("добавь сыр в Inbox"), ws, rec.sink()).wait();
    assert_eq!(out.error, None);
    assert!(out.message.commit.is_some(), "commit hash on the answer");
    let log = git(&["log", "-1", "--format=%s", "--name-only"]);
    assert!(log.starts_with("Sage · AI · "), "{log}");
    assert!(log.contains("Inbox.md"));
}

#[test]
fn enter_to_first_event_under_5ms() {
    let p = Arc::new(FakeProvider::cloud(vec![FakeStep::text("ok"); 20]));
    let e = env(p);
    let s = e.session();
    let mut worst = Duration::ZERO;
    for _ in 0..20 {
        let t = Arc::new(Mutex::new(None));
        let t2 = t.clone();
        let start = Instant::now();
        let h = e.agent.send(s, UserInput::text("hi"), e.ws(), Arc::new(move |ev| {
            let mut g = t2.lock().unwrap();
            if g.is_none() {
                assert_eq!(ev, AgentEvent::Thinking);
                *g = Some(start.elapsed());
            }
        }));
        h.wait();
        worst = worst.max(t.lock().unwrap().unwrap());
    }
    eprintln!("Enter → first AgentEvent worst of 20: {worst:?}");
    assert!(worst <= Duration::from_millis(5), "{worst:?}");
}

fn fixtures() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

#[allow(dead_code)]
fn _unused(_: ToolCall) {}

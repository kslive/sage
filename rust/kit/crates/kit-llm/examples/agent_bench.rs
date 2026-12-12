//! Local agent-step benchmark for [`kit_llm::ModelHost`] (dev tool, W06 acceptance numbers).
//!
//! `agent_bench <model_dir> [section…]` — sections: `steps` (TTFT per agent step with vs without the
//! prefix cache, 2k-token prompt), `decode` (tok/s), `validity` (tool-call validity on a scripted
//! ru/en set, grammar on vs off), `residency` (resident across turns, idle unload, memory pressure).
//! Default: all. Prints one `key=value` line per measurement + peak memory.
use kit_llm::{
    CallPolicy, ChatMessage, GenFinish, GenRequest, GenStats, GrammarOpts, HostConfig, ModelHost, ModelSpec, ParseEvent, PathTrie,
    ToolCall, ToolDef,
};
use kit_platform::http::CancelToken;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn paths() -> Vec<String> {
    let mut p = vec!["".to_string()];
    let folders = [
        "Work/", "Work/U/", "Work/U/Meetings/", "Work/W/", "Work/W/Meetings/", "Work/W/Docs/", "Personal/", "Personal/Health/",
        "Projects/", "Projects/Sage/", "Projects/Ember/", "Archive/", "Inbox/",
    ];
    p.extend(folders.iter().map(|s| s.to_string()));
    for d in 1..=30 {
        p.push(format!("Work/W/Meetings/2026-11-{d:02}.md"));
        if d % 2 == 0 {
            p.push(format!("Work/U/Meetings/2026-11-{d:02}.md"));
        }
    }
    for (f, names) in [
        ("Projects/Sage/", &["roadmap", "release-2.0", "ideas", "bugs"][..]),
        ("Projects/Ember/", &["roadmap", "summary-quality"][..]),
        ("Personal/", &["старое", "книги", "путешествия"][..]),
        ("Personal/Health/", &["бег", "сон"][..]),
        ("Work/W/Docs/", &["budget-q3", "hiring", "onboarding"][..]),
    ] {
        for n in names {
            p.push(format!("{f}{n}.md"));
        }
    }
    p.push("Inbox.md".into());
    p
}

fn obj(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required})
}

fn tools() -> Vec<ToolDef> {
    let s = json!({"type": "string"});
    let mut t = vec![
        ToolDef::new("get_context", "Where the user is: vault, current folder and note, date.", obj(json!({}), &[])),
        ToolDef::new("list", "List a folder: subfolders and notes.", obj(json!({"path": s, "limit": {"type": "integer"}}), &["path"])),
        ToolDef::new("tree", "Folder tree under a path.", obj(json!({"path": s, "depth": {"type": "integer"}}), &["path"])),
        ToolDef::new("read", "Read a note (paged).", obj(json!({"path": s, "offset_line": {"type": "integer"}, "limit_lines": {"type": "integer"}}), &["path"])),
        ToolDef::new("search", "Full-text search in notes.", obj(json!({"query": s, "folder": s, "limit": {"type": "integer"}}), &["query"])),
        ToolDef::new(
            "find_by_date",
            "Notes by date (from note names and dates).",
            obj(json!({"from": s, "to": s, "folder": s, "field": {"enum": ["name", "modified", "created"]}}), &["from"]),
        ),
        ToolDef::new("notes_with_tag", "Notes with a tag.", obj(json!({"tag": s}), &["tag"])),
        ToolDef::new("create_note", "Create a note.", obj(json!({"path": s, "content": s}), &["path", "content"])),
        ToolDef::new("append", "Append text to a note.", obj(json!({"path": s, "text": s}), &["path", "text"])),
        ToolDef::new("move", "Move a note or folder into a folder.", obj(json!({"path": s, "to_folder": s}), &["path", "to_folder"])),
        ToolDef::new("rename", "Rename a note or folder.", obj(json!({"path": s, "new_name": s}), &["path", "new_name"])),
        ToolDef::new("delete", "Delete a note (asks the user to confirm).", obj(json!({"path": s}), &["path"])),
    ];
    for d in t.iter_mut() {
        match d.name.as_str() {
            "list" | "tree" | "read" | "append" | "delete" | "rename" => d.path_params = vec!["path".into()],
            "move" => d.path_params = vec!["path".into(), "to_folder".into()],
            "search" | "find_by_date" => d.path_params = vec!["folder".into()],
            "create_note" => d.new_path_params = vec!["path".into()],
            _ => {}
        }
    }
    t
}

fn system(cwd: &str) -> ChatMessage {
    let mut ws = String::new();
    ws.push_str("<workspace>\nvault: demo-space (1494 notes, 162 folders)\n");
    ws.push_str(&format!("current folder: {cwd}\ncurrent note: none\ndate: 2026-12-12 (Saturday), timezone Europe/Moscow\nlanguage: ru\n"));
    ws.push_str("all paths:\n");
    for p in paths().iter().filter(|p| !p.is_empty()) {
        ws.push_str(&format!("- {p}\n"));
    }
    ws.push_str("</workspace>");
    ChatMessage::system(format!(
        "You are Sage, the notes assistant inside the user's vault. Use the tools to look at the vault before answering; \
         never invent folders or notes. Paths are relative to the vault root. Answer briefly in the user's language and cite notes as \
         [Title](path).\n\n{ws}"
    ))
}

fn req(messages: Vec<ChatMessage>, grammar: bool, seed: u64) -> GenRequest {
    GenRequest {
        messages,
        tools: tools(),
        grammar: grammar.then(|| GrammarOpts { policy: CallPolicy::Auto, paths: Some(Arc::new(PathTrie::new(paths()))) }),
        max_tokens: 512,
        temperature: 0.3,
        top_p: 0.9,
        seed: Some(seed),
        ..GenRequest::default()
    }
}

fn run(host: &ModelHost, r: GenRequest) -> (GenStats, Vec<ToolCall>, String, u32) {
    let cancel = CancelToken::new();
    let mut calls = Vec::new();
    let mut text = String::new();
    let mut malformed = 0;
    let stats = host
        .generate(r, &cancel, &mut |e| match e {
            ParseEvent::Call(c) => calls.push(c),
            ParseEvent::Text(t) => text.push_str(&t),
            ParseEvent::Malformed(_) => malformed += 1,
            _ => {}
        })
        .expect("generate");
    (stats, calls, text, malformed)
}

fn line(tag: &str, s: &GenStats) {
    println!(
        "{tag}: prompt={} reused={} prefill={} ttft_ms={:.0} gen={} tok_s={:.1} finish={:?} calls={} grammar_us_per_tok={:.0} mlx_peak_mb={}",
        s.prompt_tokens,
        s.reused_tokens,
        s.prefill_tokens,
        s.ttft.as_secs_f64() * 1e3,
        s.generated_tokens,
        s.tok_per_s,
        s.finish,
        s.calls,
        if s.grammar_tokens > 0 { s.grammar_time.as_secs_f64() * 1e6 / s.grammar_tokens as f64 } else { 0.0 },
        s.peak_memory / (1 << 20)
    );
}

fn validate(c: &ToolCall, trie: &PathTrie) -> Result<(), String> {
    let all = tools();
    let t = all.iter().find(|t| t.name == c.name).ok_or_else(|| format!("unknown tool {}", c.name))?;
    let props = t.parameters["properties"].as_object().unwrap();
    for r in t.parameters["required"].as_array().unwrap() {
        if !c.arguments.contains_key(r.as_str().unwrap()) {
            return Err(format!("{}: missing {r}", c.name));
        }
    }
    for (k, v) in &c.arguments {
        let s = props.get(k).ok_or_else(|| format!("{}: unknown arg {k}", c.name))?;
        let ok = match s.get("enum") {
            Some(e) => e.as_array().unwrap().contains(v),
            None => match s["type"].as_str().unwrap_or("") {
                "string" => v.is_string(),
                "integer" => v.is_i64(),
                _ => true,
            },
        };
        if !ok {
            return Err(format!("{}: bad {k}={v}", c.name));
        }
        if t.path_params.contains(k) && !trie.contains(v.as_str().unwrap_or("\u{0}")) {
            return Err(format!("{}: path not in vault {k}={v}", c.name));
        }
        if t.new_path_params.contains(k) && !trie.accepts_new(v.as_str().unwrap_or("")) {
            return Err(format!("{}: bad new path {k}={v}", c.name));
        }
    }
    Ok(())
}

const PROMPTS: [(&str, &str); 20] = [
    ("Work", "что лежит в папке Work/W/Meetings?"),
    ("Work", "What's in Work/U/Meetings?"),
    ("", "открой заметку Inbox.md"),
    ("", "найди заметки про бюджет"),
    ("Work/W", "какие встречи были вчера?"),
    ("Personal", "создай заметку «Идеи» в папке Personal с текстом «первая идея»"),
    ("", "переименуй Inbox.md в Входящие.md"),
    ("Work/W", "перенеси Work/W/Meetings/2026-11-03.md в Archive"),
    ("Personal", "удали заметку Personal/старое.md"),
    ("", "Show me the tree of Projects"),
    ("Work/W", "что в подпапке Meetings?"),
    ("Work/W/Docs", "где я?"),
    ("", "найди заметки за ноябрь про релиз"),
    ("", "добавь в Inbox.md строку «купить молоко»"),
    ("", "Read Projects/Sage/roadmap.md"),
    ("Work", "Create a note called Weekly review in Work"),
    ("", "в каких заметках есть тег #идеи?"),
    ("", "что в папке Work?"),
    ("Personal", "List all notes in Personal"),
    ("Work/U", "открой последнюю встречу в Work/U/Meetings"),
];

fn rss_mb() -> u64 {
    // SAFETY: getrusage on the current process with a valid out-pointer.
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    ru.ru_maxrss as u64 / (1 << 20) // bytes on macOS
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::path::PathBuf::from(&args[1]);
    let sections: Vec<&str> = if args.len() > 2 { args[2..].iter().map(String::as_str).collect() } else { vec!["steps", "decode", "validity", "residency"] };
    let spec = ModelSpec { id: dir.file_name().unwrap().to_string_lossy().into_owned(), dir: dir.clone() };
    let prefill_step = std::env::var("PREFILL").ok().and_then(|v| v.parse().ok()).unwrap_or(HostConfig::default().prefill_step);
    let host = ModelHost::new(HostConfig { idle_unload: None, prefill_step, ..HostConfig::default() });
    let t = Instant::now();
    host.ensure_loaded(&spec).expect("load");
    println!("load_s={:.2} format={:?}", t.elapsed().as_secs_f64(), host.tool_format());
    let trie = PathTrie::new(paths());

    if sections.contains(&"steps") {
        let user = ChatMessage::user("что лежит в папке Work/W/Meetings?");
        let step1 = vec![system("Work/W"), user.clone()];
        // Warm-up (Metal kernels JIT), then measured runs.
        run(&host, req(step1.clone(), true, 1));
        host.reset_prefix_cache();
        let (s1, calls, _, _) = run(&host, req(step1.clone(), true, 1));
        line("step1_full_prefill", &s1);
        let call = calls.first().cloned().unwrap_or(ToolCall {
            id: "call_0".into(),
            name: "list".into(),
            arguments: json!({"path": "Work/W/Meetings"}).as_object().unwrap().clone(),
        });
        println!("step1_call={} {}", call.name, Value::Object(call.arguments.clone()));
        let listing: String = (1..=30).map(|d| format!("2026-11-{d:02}.md — встреча, {} строк\n", 20 + d)).collect();
        let mut step2 = step1.clone();
        step2.push(ChatMessage::assistant_calls("", vec![call.clone()]));
        step2.push(ChatMessage::tool(&call, format!("Work/W/Meetings: 30 notes\n{listing}")));
        let (s2, _, text2, _) = run(&host, req(step2.clone(), true, 2));
        line("step2_prefix_cache", &s2);
        println!("step2_reuse_pct={:.0} step2_prefill_pct_of_step1={:.0}", 100.0 * s2.reused_tokens as f64 / s2.prompt_tokens as f64, 100.0 * s2.prefill_tokens as f64 / s1.prompt_tokens as f64);
        // Next turn: the previous turn's answer + a follow-up (cache from this turn kept).
        let mut turn2 = step2.clone();
        turn2.push(ChatMessage::assistant(if text2.is_empty() { "В папке 30 заметок.".to_string() } else { text2 }));
        turn2.push(ChatMessage::user("а в Work/U/Meetings?"));
        let (s3, _, _, _) = run(&host, req(turn2.clone(), true, 3));
        line("turn2_step1_prefix_cache", &s3);
        host.reset_prefix_cache();
        let (s2n, _, _, _) = run(&host, req(step2.clone(), true, 2));
        line("step2_no_cache", &s2n);
        host.reset_prefix_cache();
        let (s3n, _, _, _) = run(&host, req(turn2, true, 3));
        line("turn2_step1_no_cache", &s3n);
    }

    if sections.contains(&"decode") {
        let msgs = vec![
            ChatMessage::system("You are a helpful assistant. Answer in Russian."),
            ChatMessage::user("Напиши подробный план подготовки к релизу приложения для заметок: 10 пунктов, по 2–3 предложения в каждом."),
        ];
        let r = GenRequest { messages: msgs, tools: vec![], grammar: None, max_tokens: 400, temperature: 0.6, top_p: 0.95, seed: Some(5), ..GenRequest::default() };
        let (s, _, text, _) = run(&host, r);
        line("decode_free_text", &s);
        let cjk = text.chars().filter(|c| kit_llm::script_guard::is_cjk(*c as u32)).count();
        println!("decode_cjk_chars={cjk} decode_chars={}", text.chars().count());
    }

    if sections.contains(&"validity") {
        for grammar in [true, false] {
            let (mut valid, mut with_call, mut malformed_total) = (0, 0, 0);
            let mut overhead = (Duration::ZERO, 0usize);
            let mut ttfts = Vec::new();
            for (i, (cwd, prompt)) in PROMPTS.iter().enumerate() {
                let (s, calls, text, malformed) = run(&host, req(vec![system(cwd), ChatMessage::user(*prompt)], grammar, 100 + i as u64));
                ttfts.push(s.ttft.as_secs_f64());
                overhead.0 += s.grammar_time;
                overhead.1 += s.grammar_tokens;
                malformed_total += malformed;
                let verdict = if calls.is_empty() {
                    if malformed > 0 { "malformed".to_string() } else { format!("no call: {:.60}", text.replace('\n', " ")) }
                } else {
                    with_call += 1;
                    match calls.iter().map(|c| validate(c, &trie)).collect::<Result<Vec<_>, _>>() {
                        Ok(_) => {
                            valid += 1;
                            format!("ok {}", calls.iter().map(|c| format!("{}{}", c.name, Value::Object(c.arguments.clone()))).collect::<Vec<_>>().join(" "))
                        }
                        Err(e) => format!("INVALID {e}"),
                    }
                };
                println!("  [{}] {prompt} → {verdict} (finish {:?}, {} tok)", if grammar { "G" } else { "-" }, s.finish, s.generated_tokens);
                assert!(s.finish != GenFinish::Cancelled);
            }
            ttfts.sort_by(f64::total_cmp);
            println!(
                "validity grammar={grammar}: valid_calls={valid}/{with_call} (prompts {}) malformed={malformed_total} ttft_p50_ms={:.0} grammar_us_per_tok={:.0}",
                PROMPTS.len(),
                ttfts[ttfts.len() / 2] * 1e3,
                if overhead.1 > 0 { overhead.0.as_secs_f64() * 1e6 / overhead.1 as f64 } else { 0.0 }
            );
        }
    }

    println!("peak_rss_mb={} mlx_peak_now_mb={}", rss_mb(), kit_llm::memory::peak_memory() / (1 << 20));

    if sections.contains(&"residency") {
        host.unload();
        let h = ModelHost::new(HostConfig { idle_unload: Some(Duration::from_secs(2)), ..HostConfig::default() });
        h.ensure_loaded(&spec).unwrap();
        let msgs = vec![system("Work"), ChatMessage::user("что в папке Work?")];
        let t = Instant::now();
        run(&h, req(msgs.clone(), true, 9));
        let t1 = t.elapsed();
        let t = Instant::now();
        h.ensure_loaded(&spec).unwrap();
        run(&h, req(msgs.clone(), true, 9));
        println!("resident_second_turn: ensure_loaded+step_ms={:.0} (first {:.0}) loaded={}", t.elapsed().as_secs_f64() * 1e3, t1.as_secs_f64() * 1e3, h.loaded().is_some());
        std::thread::sleep(Duration::from_millis(3200));
        println!("idle_unload_after_2s: loaded={}", h.loaded().is_some());
        h.ensure_loaded(&spec).unwrap();
        h.handle_memory_pressure();
        println!("memory_pressure_unload: loaded={}", h.loaded().is_some());
    }
}

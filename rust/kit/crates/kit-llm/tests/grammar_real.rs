//! Grammar on real vocabularies (Qwen3.5 248k, Qwen3 151k, GigaChat 128k): random-logit sampling in
//! call mode always yields a schema-valid call with existing paths, and the per-token CPU cost of the
//! mask. Needs downloaded tokenizer directories (tokenizer.json + tokenizer_config.json +
//! chat_template.jinja): `KIT_TEST_TOKENIZERS=dir1:dir2 cargo test --release --test grammar_real -- --ignored --nocapture`.
use kit_llm::grammar::GrammarMask;
use kit_llm::tokenizer::ChatTokenizer;
use kit_llm::tool_parser::{ParseEvent, ToolCallParser};
use kit_llm::{PathTrie, ToolDef};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn tools() -> Vec<ToolDef> {
    let mut list = ToolDef::new(
        "list",
        "List a folder",
        json!({"type": "object", "properties": {"path": {"type": "string"}, "limit": {"type": "integer"}}, "required": ["path"]}),
    );
    list.path_params = vec!["path".into()];
    let mut create = ToolDef::new(
        "create_note",
        "Create a note",
        json!({"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}}, "required": ["path", "content"]}),
    );
    create.new_path_params = vec!["path".into()];
    let find = ToolDef::new(
        "find_by_date",
        "Notes by date",
        json!({"type": "object", "properties": {"from": {"type": "string"}, "field": {"enum": ["name", "modified"]}, "recursive": {"type": "boolean"}}, "required": ["from"]}),
    );
    vec![list, create, find]
}

fn trie() -> PathTrie {
    let mut p: Vec<String> = vec!["".into(), "Work/".into(), "Work/W/".into(), "Work/W/Meetings/".into(), "Личное/".into()];
    p.extend((1..=30).map(|d| format!("Work/W/Meetings/2026-11-{d:02}.md")));
    PathTrie::new(p)
}

#[test]
#[ignore = "needs KIT_TEST_TOKENIZERS"]
fn real_vocab_random_calls_valid_and_fast() {
    let dirs = std::env::var("KIT_TEST_TOKENIZERS").expect("KIT_TEST_TOKENIZERS");
    let n: usize = std::env::var("KIT_GRAMMAR_SAMPLES").ok().and_then(|v| v.parse().ok()).unwrap_or(1000);
    let trie = trie();
    for dir in dirs.split(':') {
        let tok = ChatTokenizer::load(std::path::Path::new(dir)).unwrap();
        let fmt = tok.tool_format().expect("tool format");
        let t = Instant::now();
        let vocab = tok.vocab_index();
        let build = t.elapsed();
        let g = GrammarMask::from_vocab(vocab.clone(), fmt, &tools(), Some(Arc::new(trie.clone())));
        // Short pieces with a quote / '<' / newline, used to end random free text.
        let closers: Vec<u32> = (0..vocab.len() as u32)
            .filter(|&i| !vocab.is_added(i) && vocab.bytes(i).len() <= 4 && vocab.bytes(i).iter().any(|&b| matches!(b, b'"' | b'<' | b'\n')))
            .collect();
        let endings: Vec<Vec<u32>> =
            ["\n</parameter>", "\"", "\n"].iter().map(|s| tok.encode(s, false).unwrap()).collect();
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = move |k: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % k as u64) as usize
        };
        let (mut cost, mut steps, mut worst) = (Duration::ZERO, 0usize, Duration::ZERO);
        for _ in 0..n {
            let mut m = g.start();
            let mut text = String::from(fmt.opener());
            let mut bytes = Vec::new();
            let mut guard = 0;
            let mut free_run = 0;
            while !m.can_stop() {
                guard += 1;
                assert!(guard < 3000, "no termination: {:?}", String::from_utf8_lossy(&bytes));
                // A long random free value is ended the way a model ends it: the terminator's own
                // tokens (`</parameter>` / `"` / newline), when the grammar accepts them all.
                if m.is_free()
                    && free_run > 12
                    && let Some(seq) = endings.iter().find(|seq| {
                        let mut c = m.clone();
                        seq.iter().all(|&t| c.feed_token(t))
                    })
                {
                    for &t in seq {
                        assert!(m.feed_token(t));
                        bytes.extend_from_slice(vocab.bytes(t));
                    }
                    free_run = 0;
                    continue;
                }
                free_run = if m.is_free() { free_run + 1 } else { 0 };
                let t = Instant::now();
                let pick = if m.is_free() {
                    // Free text: random vocabulary tokens validated by the matcher (what the host's
                    // top-k validation does); every 4th step a short closing piece.
                    let c: Vec<u32> = if rnd(4) == 0 {
                        closers.iter().copied().filter(|&i| m.accepts(i)).collect()
                    } else {
                        (0..64).map(|_| rnd(vocab.len()) as u32).filter(|&i| m.accepts(i)).collect()
                    };
                    if c.is_empty() { None } else { Some(c[rnd(c.len())]) }
                } else {
                    None
                };
                let pick = pick.unwrap_or_else(|| {
                    let a = g.allowed(&m);
                    assert!(!a.is_empty(), "dead end: {:?}", String::from_utf8_lossy(&bytes));
                    a[rnd(a.len())]
                });
                let dt = t.elapsed();
                cost += dt;
                worst = worst.max(dt);
                steps += 1;
                assert!(m.feed_token(pick));
                bytes.extend_from_slice(vocab.bytes(pick));
            }
            text.push_str(&String::from_utf8_lossy(&bytes));
            let mut p = ToolCallParser::new(fmt).with_tools(&tools());
            let mut ev = p.push(&text);
            ev.extend(p.finish());
            let calls: Vec<_> = ev.iter().filter_map(|e| if let ParseEvent::Call(c) = e { Some(c) } else { None }).collect();
            assert_eq!(calls.len(), 1, "{text:?} → {ev:?}");
            let c = calls[0];
            if let Some(p) = c.arguments.get("path").and_then(|v| v.as_str()) {
                if c.name == "create_note" {
                    assert!(trie.accepts_new(p), "{text:?}");
                } else {
                    assert!(trie.contains(p), "{text:?}");
                }
            }
        }
        println!(
            "{dir}: format {fmt:?}, vocab {} (index built in {:.0} ms), {n} calls, {steps} tokens, mask cost avg {:.0} µs/token, worst {:.1} ms",
            vocab.len(),
            build.as_secs_f64() * 1e3,
            cost.as_secs_f64() * 1e6 / steps as f64,
            worst.as_secs_f64() * 1e3
        );
    }
}

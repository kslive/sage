//! Synthetic chat content shared by `tests/chat_transcript.rs` and `examples/chat_bench.rs`
//! (synthetic text only; included with `#[path]`).
#![allow(dead_code)]

/// A long answer: ≈ 2k tokens with a heading, a link, a 12-row table, 3 code blocks and a list.
pub fn long_answer() -> String {
    let mut s = String::from("## Сравнение подходов\n\nНиже — таблица и примеры. Ссылка на [План](Work/W/Meetings/10.12.2026/План.md).\n\n");
    s.push_str("| Подход | Плюсы | Минусы | Сумма |\n|---|---|---|--:|\n");
    for i in 0..12 {
        s.push_str(&format!("| Вариант {i} | быстро, просто | память | {} 000 |\n", 100 + i * 15));
    }
    s.push('\n');
    for (lang, body) in [
        ("rust", "fn main() {\n    let v: Vec<u32> = (0..10).collect();\n    // сумма\n    println!(\"{}\", v.iter().sum::<u32>());\n}"),
        ("python", "def total(xs):\n    \"\"\"Сумма.\"\"\"\n    return sum(x for x in xs if x > 0)  # только положительные\n\nprint(total([1, -2, 3]))"),
        ("json", "{\n  \"budget\": 1240000,\n  \"status\": \"частично\",\n  \"items\": [1, 2, 3]\n}"),
    ] {
        s.push_str("Пример:\n\n```");
        s.push_str(lang);
        s.push('\n');
        s.push_str(body);
        s.push_str("\n```\n\n");
    }
    for i in 0..110 {
        s.push_str(&format!("- Пункт {i}: **важное** замечание про *бюджет* и `код`, плюс немного текста для объёма ответа.\n"));
    }
    s.push_str("\nИтого: индекс лучше для больших хранилищ.");
    s
}

/// Splits into token-sized chunks (3–6 chars, preferring word ends) like a model stream.
pub fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        cur.push(ch);
        let n = cur.chars().count();
        if ((ch == ' ' || ch == '\n') && n >= 3) || n >= 6 {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A short answer with code and a table (1000-message chats).
pub const SHORT_ANSWER: &str = "Короткий ответ с `кодом`, [ссылкой](Inbox.md) и таблицей:\n\n| A | B |\n|---|--:|\n| x | 1 |\n| y | 2 |\n\n```rust\nfn x() -> u32 { 42 }\n```";

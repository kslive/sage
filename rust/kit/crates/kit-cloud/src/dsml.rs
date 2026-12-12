//! DeepSeek DSML leak fallback. DeepSeek V3.2+/V4 models are trained on an internal tool-call
//! markup ("DSML") and sometimes print it into `content` instead of returning native
//! `tool_calls`, e.g. (real Sage 1.1.0 session, spec 02 B1):
//!
//! ```text
//! <｜｜DSML｜｜ calls><｜｜DSML｜｜ invoke name="list_folder"><｜｜DSML｜｜ parameter name="args" string="false">{"folder": "Work/W/Meetings"}…
//! ```
//!
//! The documented shape is `<｜DSML｜function_calls><｜DSML｜invoke name="…"><｜DSML｜parameter
//! name="…" string="true|false">value</｜DSML｜parameter></｜DSML｜invoke></｜DSML｜function_calls>`
//! (`string="true"`: raw text value, `"false"`: JSON value). The parser is lenient: one or more
//! fullwidth `｜` or ASCII `|` bars on either side of `DSML`, optional spaces, any wrapper tag name
//! (`function_calls`, `calls`, `tool_calls`), unclosed / truncated tags, a JSON value followed by
//! garbage. A lone parameter named `args` / `arguments` / `parameters` / `params` / `input` whose
//! value is an object is unwrapped into the call's arguments (the model wrapped them).
//!
//! [`extract_calls`] works on a whole text; [`DsmlFilter`] does the same on a token stream and holds
//! back anything that might be DSML so the user never sees protocol text.

use serde_json::{Map, Value};

use crate::chat::CloudToolCall;

const WRAPPER_PARAMS: [&str; 5] = ["args", "arguments", "parameters", "params", "input"];

fn is_bar(c: char) -> bool {
    c == '｜' || c == '|'
}

/// How far the text after a `<` matches the DSML marker `/? bars+ DSML`.
#[derive(PartialEq, Eq, Debug)]
enum Marker {
    /// A full marker (`<｜DSML`); the tag continues after it.
    Full,
    /// The text ends while it still could become a marker.
    Partial,
    No,
}

fn marker(after_lt: &str) -> Marker {
    let mut it = after_lt.chars().peekable();
    while let Some(&c) = it.peek() {
        if c == '/' || c.is_whitespace() {
            it.next();
        } else {
            break;
        }
    }
    let mut bars = 0;
    while let Some(&c) = it.peek() {
        if is_bar(c) {
            bars += 1;
            it.next();
        } else if c.is_whitespace() && bars > 0 {
            it.next();
        } else {
            break;
        }
    }
    if it.peek().is_none() {
        return Marker::Partial;
    }
    if bars == 0 {
        return Marker::No;
    }
    for want in "DSML".chars() {
        match it.next() {
            None => return Marker::Partial,
            Some(c) if c.eq_ignore_ascii_case(&want) => {}
            Some(_) => return Marker::No,
        }
    }
    Marker::Full
}

/// A parsed DSML tag `[start, end)` in the text.
#[derive(Debug)]
struct Tag {
    start: usize,
    end: usize,
    closing: bool,
    name: String,
    attrs: Vec<(String, String)>,
}

impl Tag {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

/// Parses the DSML tag starting at byte `start` (`text[start] == '<'`). A tag truncated by the end
/// of the text ends there.
fn parse_tag(text: &str, start: usize) -> Option<Tag> {
    let s = &text[start + 1..];
    if marker(s) != Marker::Full {
        return None;
    }
    let mut i = 0;
    let bytes: Vec<(usize, char)> = s.char_indices().collect();
    let mut closing = false;
    // Prefix: `/`, spaces, bars, spaces, DSML, bars, spaces.
    while i < bytes.len() && (bytes[i].1 == '/' || bytes[i].1.is_whitespace()) {
        closing |= bytes[i].1 == '/';
        i += 1;
    }
    while i < bytes.len() && (is_bar(bytes[i].1) || bytes[i].1.is_whitespace()) {
        i += 1;
    }
    i += 4; // DSML (ASCII, checked by `marker`)
    while i < bytes.len() && (is_bar(bytes[i].1) || bytes[i].1.is_whitespace() || bytes[i].1 == '/') {
        closing |= bytes[i].1 == '/';
        i += 1;
    }
    let mut name = String::new();
    while i < bytes.len() && (bytes[i].1.is_alphanumeric() || bytes[i].1 == '_' || bytes[i].1 == '-') {
        name.push(bytes[i].1);
        i += 1;
    }
    let mut attrs = vec![];
    let end_of = |i: usize| if i < bytes.len() { start + 1 + bytes[i].0 } else { text.len() };
    loop {
        while i < bytes.len() && bytes[i].1.is_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return Some(Tag { start, end: text.len(), closing, name, attrs });
        }
        match bytes[i].1 {
            '>' => return Some(Tag { start, end: end_of(i + 1), closing, name, attrs }),
            '/' => i += 1,
            c if c.is_alphanumeric() || c == '_' || c == '-' => {
                let mut key = String::new();
                while i < bytes.len() && (bytes[i].1.is_alphanumeric() || bytes[i].1 == '_' || bytes[i].1 == '-') {
                    key.push(bytes[i].1);
                    i += 1;
                }
                while i < bytes.len() && bytes[i].1.is_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i].1 == '=' {
                    i += 1;
                    while i < bytes.len() && bytes[i].1.is_whitespace() {
                        i += 1;
                    }
                    let quote = bytes.get(i).map(|b| b.1).filter(|c| *c == '"' || *c == '\'');
                    let mut val = String::new();
                    if let Some(q) = quote {
                        i += 1;
                        while i < bytes.len() && bytes[i].1 != q {
                            val.push(bytes[i].1);
                            i += 1;
                        }
                        i += 1; // closing quote
                    } else {
                        while i < bytes.len() && !bytes[i].1.is_whitespace() && bytes[i].1 != '>' {
                            val.push(bytes[i].1);
                            i += 1;
                        }
                    }
                    attrs.push((key, val));
                } else {
                    attrs.push((key, String::new()));
                }
            }
            _ => i += 1,
        }
    }
}

fn next_tag(text: &str, from: usize) -> Option<Tag> {
    let mut pos = from;
    while let Some(off) = text.get(pos..)?.find('<') {
        let at = pos + off;
        if let Some(tag) = parse_tag(text, at) {
            return Some(tag);
        }
        pos = at + 1;
    }
    None
}

/// Byte offset of the first full DSML marker in `text`.
pub(crate) fn find_marker(text: &str) -> Option<usize> {
    text.match_indices('<').map(|(i, _)| i).find(|&i| marker(&text[i + 1..]) == Marker::Full)
}

fn param_value(raw: &str, string_attr: Option<&str>) -> Value {
    match string_attr.map(str::to_ascii_lowercase).as_deref() {
        Some("true") => Value::String(raw.to_string()),
        Some(_) => {
            let t = raw.trim();
            // JSON value, tolerating trailing garbage (truncated leak, "…").
            match serde_json::Deserializer::from_str(t).into_iter::<Value>().next() {
                Some(Ok(v)) => v,
                _ => Value::String(t.to_string()),
            }
        }
        None => {
            let t = raw.trim();
            serde_json::from_str(t).unwrap_or_else(|_| Value::String(t.to_string()))
        }
    }
}

fn finish_call(cur: &mut Option<(String, Vec<(String, Value)>)>, calls: &mut Vec<CloudToolCall>) {
    let Some((name, params)) = cur.take() else { return };
    if name.is_empty() {
        return;
    }
    let args = match params.as_slice() {
        [(k, Value::Object(o))] if WRAPPER_PARAMS.contains(&k.to_ascii_lowercase().as_str()) => o.clone(),
        _ => params.into_iter().collect::<Map<String, Value>>(),
    };
    calls.push(CloudToolCall { id: format!("dsml_{}", calls.len()), name, arguments: Value::Object(args).to_string() });
}

/// Extracts tool calls from a DSML leak. Returns `None` when `text` has no DSML call. The visible
/// text = everything before the first DSML tag + everything after the closing wrapper tag, trimmed.
/// Call ids are `dsml_<n>`; arguments are a JSON object string.
pub fn extract_calls(text: &str) -> Option<(String, Vec<CloudToolCall>)> {
    let first = next_tag(text, 0)?;
    let before = text[..first.start].trim_end();
    let mut calls = vec![];
    let mut cur: Option<(String, Vec<(String, Value)>)> = None;
    let mut tail_from: Option<usize> = None;
    let mut pos = first.start;
    while let Some(tag) = next_tag(text, pos) {
        let name = tag.name.to_ascii_lowercase();
        match (tag.closing, name.as_str()) {
            (false, "invoke") => {
                finish_call(&mut cur, &mut calls);
                cur = Some((tag.attr("name").unwrap_or_default().trim().to_string(), vec![]));
                tail_from = None;
            }
            (true, "invoke") => finish_call(&mut cur, &mut calls),
            (false, "parameter") => {
                let value_end = next_tag(text, tag.end).map_or(text.len(), |t| t.start);
                let value = param_value(&text[tag.end..value_end], tag.attr("string"));
                if let Some((_, params)) = cur.as_mut() {
                    params.push((tag.attr("name").unwrap_or_default().to_string(), value));
                }
                pos = value_end;
                continue;
            }
            (true, "parameter") => {}
            (true, _) => {
                // Closing wrapper (`function_calls` / `calls` / `tool_calls`): text after it is visible.
                finish_call(&mut cur, &mut calls);
                tail_from = Some(tag.end);
            }
            (false, _) => tail_from = None,
        }
        pos = tag.end;
    }
    finish_call(&mut cur, &mut calls);
    if calls.is_empty() {
        return None;
    }
    let tail = tail_from.map_or("", |t| text[t..].trim());
    let visible = match (before.is_empty(), tail.is_empty()) {
        (_, true) => before.to_string(),
        (true, false) => tail.to_string(),
        (false, false) => format!("{before}\n{tail}"),
    };
    Some((visible, calls))
}

/// Streaming DSML guard for `content` deltas: passes text through, holds back a possible marker
/// split across deltas, and swallows everything from the first DSML marker on. [`Self::finish`]
/// parses the swallowed part ([`extract_calls`]); unparseable DSML is dropped, never shown.
#[derive(Debug, Default)]
pub struct DsmlFilter {
    held: String,
    raw: Option<String>,
}

impl DsmlFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds one delta; returns the text that is safe to show now (may be empty).
    pub fn push(&mut self, delta: &str) -> String {
        if let Some(raw) = &mut self.raw {
            raw.push_str(delta);
            return String::new();
        }
        self.held.push_str(delta);
        if let Some(at) = find_marker(&self.held) {
            let out = self.held[..at].to_string();
            self.raw = Some(self.held[at..].to_string());
            self.held.clear();
            return out;
        }
        // Hold back from the last '<' that could still become a marker.
        let keep_from = self
            .held
            .match_indices('<')
            .map(|(i, _)| i)
            .rev()
            .take_while(|&i| self.held.len() - i <= 48)
            .filter(|&i| marker(&self.held[i + 1..]) == Marker::Partial)
            .last()
            .unwrap_or(self.held.len());
        let out = self.held[..keep_from].to_string();
        self.held.drain(..keep_from);
        out
    }

    /// True once a DSML marker was seen (the rest of the content is swallowed).
    pub fn in_dsml(&self) -> bool {
        self.raw.is_some()
    }

    /// End of the content: (text still to show, calls extracted from the swallowed DSML).
    pub fn finish(&mut self) -> (String, Vec<CloudToolCall>) {
        let held = std::mem::take(&mut self.held);
        match self.raw.take() {
            None => (held, vec![]),
            Some(raw) => match extract_calls(&raw) {
                Some((visible, calls)) => (visible, calls),
                None => (String::new(), vec![]),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Verbatim from spec 02 B1 (the "…" is part of the recorded excerpt: a truncated leak).
    const B1: &str = "<｜｜DSML｜｜ calls><｜｜DSML｜｜ invoke name=\"list_folder\"><｜｜DSML｜｜ parameter name=\"args\" string=\"false\">{\"folder\": \"Work/W/Meetings\"}…";

    fn args(c: &CloudToolCall) -> Value {
        serde_json::from_str(&c.arguments).unwrap()
    }

    #[test]
    fn real_b1_failure_text() {
        let (visible, calls) = extract_calls(B1).expect("calls");
        assert_eq!(visible, "");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "list_folder");
        assert_eq!(calls[0].id, "dsml_0");
        assert_eq!(args(&calls[0]), json!({"folder": "Work/W/Meetings"}));
    }

    #[test]
    fn documented_shape_with_text_around_and_two_invokes() {
        let t = "Сейчас посмотрю.\n<｜DSML｜function_calls>\n<｜DSML｜invoke name=\"list\">\n<｜DSML｜parameter name=\"path\" string=\"true\">Work/W/Meetings</｜DSML｜parameter>\n<｜DSML｜parameter name=\"depth\" string=\"false\">2</｜DSML｜parameter>\n</｜DSML｜invoke>\n<｜DSML｜invoke name=\"read\">\n<｜DSML｜parameter name=\"path\" string=\"true\">a <b> & c.md</｜DSML｜parameter>\n</｜DSML｜invoke>\n</｜DSML｜function_calls>\nГотово.";
        let (visible, calls) = extract_calls(t).unwrap();
        assert_eq!(visible, "Сейчас посмотрю.\nГотово.");
        assert_eq!(calls.len(), 2);
        assert_eq!(args(&calls[0]), json!({"path": "Work/W/Meetings", "depth": 2}));
        assert_eq!(calls[1].name, "read");
        assert_eq!(calls[1].id, "dsml_1");
        assert_eq!(args(&calls[1]), json!({"path": "a <b> & c.md"}));
    }

    #[test]
    fn ascii_bars_no_string_attr_and_no_calls() {
        let t = "<|DSML|tool_calls><|DSML|invoke name=\"search\"><|DSML|parameter name=\"query\">встречи</|DSML|parameter><|DSML|parameter name=\"limit\">5</|DSML|parameter></|DSML|invoke></|DSML|tool_calls>";
        let (_, calls) = extract_calls(t).unwrap();
        assert_eq!(args(&calls[0]), json!({"query": "встречи", "limit": 5}));
        assert!(extract_calls("plain text with <b>html</b> and a | pipe").is_none());
        assert!(extract_calls("<｜DSML｜function_calls></｜DSML｜function_calls>").is_none());
    }

    #[test]
    fn filter_holds_split_marker_and_extracts_at_finish() {
        let full = format!("Сейчас посмотрю. a<b {B1}");
        // Feed one char at a time: the user never sees DSML.
        let mut f = DsmlFilter::new();
        let mut shown = String::new();
        for c in full.chars() {
            shown += &f.push(&c.to_string());
        }
        let (tail, calls) = f.finish();
        shown += &tail;
        assert_eq!(shown, "Сейчас посмотрю. a<b ");
        assert_eq!(calls.len(), 1);
        assert_eq!(args(&calls[0]), json!({"folder": "Work/W/Meetings"}));
    }

    #[test]
    fn filter_releases_harmless_angle_brackets() {
        let mut f = DsmlFilter::new();
        assert_eq!(f.push("x <"), "x ");
        assert_eq!(f.push("|"), "");
        assert_eq!(f.push(" y z"), "<| y z");
        assert_eq!(f.push("<"), "");
        assert_eq!(f.finish(), ("<".to_string(), vec![]));
    }

    #[test]
    fn unparseable_dsml_is_dropped_not_shown() {
        let mut f = DsmlFilter::new();
        assert_eq!(f.push("Ok <｜DSML｜function_calls> garbage"), "Ok ");
        assert_eq!(f.finish(), (String::new(), vec![]));
    }
}

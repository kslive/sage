//! YAML frontmatter (the subset notes use: scalars, flow/block lists, block scalars; nested maps are
//! kept verbatim). Parsing never fails: anything unrecognised becomes a string or `Raw`.
//! [`apply_patch`] rewrites only the patched keys and keeps every other byte of the note.

use std::ops::Range;

use chrono::NaiveDate;
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq)]
pub enum FmValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<FmValue>),
    /// Unsupported structure (nested map), verbatim source lines after the key.
    Raw(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub key: String,
    pub value: FmValue,
    /// Byte range of the entry's lines (key line + continuation lines, incl. the final newline).
    pub lines: Range<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frontmatter {
    /// The whole block, from the opening `---` to the end of the closing line.
    pub range: Range<usize>,
    /// Byte range of the YAML between the fences.
    pub inner: Range<usize>,
    pub entries: Vec<Entry>,
}

impl Frontmatter {
    pub fn get(&self, key: &str) -> Option<&FmValue> {
        self.entries.iter().find(|e| e.key == key).map(|e| &e.value)
    }

    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        for e in &self.entries {
            m.insert(e.key.clone(), e.value.to_json());
        }
        Value::Object(m)
    }

    /// `tags` / `tag` as a list (flow list, block list or comma/space separated string), without `#`.
    pub fn tags(&self) -> Vec<String> {
        let mut out = Vec::new();
        for key in ["tags", "tag"] {
            match self.get(key) {
                Some(FmValue::List(items)) => {
                    out.extend(items.iter().filter_map(|v| v.as_text()).flat_map(split_tag_string))
                }
                Some(v) => out.extend(v.as_text().into_iter().flat_map(split_tag_string)),
                None => {}
            }
        }
        out
    }

    /// `date` (or `created`) as a calendar date.
    pub fn date(&self) -> Option<NaiveDate> {
        ["date", "created", "day"]
            .iter()
            .filter_map(|k| self.get(k))
            .filter_map(|v| v.as_text())
            .find_map(|s| super::dates::date_in_text(&s))
    }
}

fn split_tag_string(s: String) -> Vec<String> {
    s.split(|c: char| c == ',' || c.is_whitespace())
        .map(|t| t.trim().trim_start_matches('#').to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

impl FmValue {
    pub fn to_json(&self) -> Value {
        match self {
            FmValue::Null => Value::Null,
            FmValue::Bool(b) => Value::Bool(*b),
            FmValue::Int(i) => Value::from(*i),
            FmValue::Float(f) => serde_json::Number::from_f64(*f).map(Value::Number).unwrap_or(Value::Null),
            FmValue::Str(s) | FmValue::Raw(s) => Value::String(s.clone()),
            FmValue::List(v) => Value::Array(v.iter().map(FmValue::to_json).collect()),
        }
    }

    /// Scalars as text (numbers/bools stringified); lists/null → None.
    pub fn as_text(&self) -> Option<String> {
        match self {
            FmValue::Str(s) | FmValue::Raw(s) => Some(s.clone()),
            FmValue::Int(i) => Some(i.to_string()),
            FmValue::Float(f) => Some(f.to_string()),
            FmValue::Bool(b) => Some(b.to_string()),
            FmValue::Null | FmValue::List(_) => None,
        }
    }
}

/// Lines of `text` as (start, end_without_newline, end_with_newline).
fn lines_from(text: &str, from: usize) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
    let mut pos = from;
    std::iter::from_fn(move || {
        if pos >= text.len() {
            return None;
        }
        let start = pos;
        let (end, next) = match text[pos..].find('\n') {
            Some(i) => (pos + i, pos + i + 1),
            None => (text.len(), text.len()),
        };
        pos = next;
        let end = if end > start && text.as_bytes()[end - 1] == b'\r' { end - 1 } else { end };
        Some((start, end, next))
    })
}

/// Parses the frontmatter at the very start of `text` (optional BOM). None when absent or unclosed.
pub fn parse(text: &str) -> Option<Frontmatter> {
    let bom = if text.starts_with('\u{FEFF}') { '\u{FEFF}'.len_utf8() } else { 0 };
    let mut lines = lines_from(text, bom);
    let (s, e, inner_start) = lines.next()?;
    if text[s..e].trim_end() != "---" {
        return None;
    }
    let mut raw_lines = Vec::new();
    let mut close = None;
    for (s, e, n) in lines {
        let l = &text[s..e];
        if l.trim_end() == "---" || l.trim_end() == "..." {
            close = Some((s, n));
            break;
        }
        raw_lines.push((s, e, n));
    }
    let (inner_end, block_end) = close?;
    let entries = parse_entries(text, &raw_lines);
    Some(Frontmatter { range: bom..block_end, inner: inner_start..inner_end, entries })
}

fn parse_entries(text: &str, lines: &[(usize, usize, usize)]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let (s, e, n) = lines[i];
        let line = &text[s..e];
        let top = !line.starts_with([' ', '\t']) && !line.trim().is_empty() && !line.trim_start().starts_with('#');
        let Some(colon) = top.then(|| key_colon(line)).flatten() else {
            i += 1;
            continue;
        };
        let key = unquote(line[..colon].trim());
        let rest = strip_comment(line[colon + 1..].trim());
        // Continuation lines: indented, list items, or blank lines followed by more of them.
        let mut j = i + 1;
        let mut end = n;
        while j < lines.len() {
            let (cs, ce, cn) = lines[j];
            let l = &text[cs..ce];
            if l.starts_with([' ', '\t']) || l.starts_with("- ") || l == "-" || l.trim().is_empty() {
                if !l.trim().is_empty() {
                    end = cn;
                }
                j += 1;
            } else {
                break;
            }
        }
        // Do not swallow trailing blank lines into the entry.
        let cont: Vec<&str> = lines[i + 1..j]
            .iter()
            .filter(|(cs, _, _)| *cs < end)
            .map(|&(cs, ce, _)| &text[cs..ce])
            .collect();
        let value = parse_value(rest, &cont);
        entries.push(Entry { key, value, lines: s..end });
        i = j;
    }
    entries
}

/// Byte index of the `key:` colon (followed by space or end of line), outside quotes.
fn key_colon(line: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ':' => {
                let after = &line[i + 1..];
                if after.is_empty() || after.starts_with([' ', '\t']) {
                    return (i > 0).then_some(i);
                }
            }
            None => {}
        }
    }
    None
}

fn strip_comment(v: &str) -> &str {
    if v.starts_with(['"', '\'']) {
        return v;
    }
    match v.find(" #") {
        Some(i) => v[..i].trim_end(),
        None if v.starts_with('#') => "",
        None => v,
    }
}

fn unquote(s: &str) -> String {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        serde_json::from_str::<String>(s).unwrap_or_else(|_| s[1..s.len() - 1].to_string())
    } else if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        s[1..s.len() - 1].replace("''", "'")
    } else {
        s.to_string()
    }
}

fn parse_value(rest: &str, cont: &[&str]) -> FmValue {
    if rest.is_empty() {
        let items: Vec<&str> = cont.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        if items.is_empty() {
            return FmValue::Null;
        }
        if items.iter().all(|l| l.starts_with("- ") || *l == "-") {
            return FmValue::List(items.iter().map(|l| scalar(strip_comment(l[1..].trim()))).collect());
        }
        return FmValue::Raw(cont.join("\n"));
    }
    if rest == "|" || rest == ">" || rest.starts_with("|-") || rest.starts_with(">-") || rest.starts_with("|+") || rest.starts_with(">+") {
        let indent = cont.iter().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
        let body: Vec<&str> = cont.iter().map(|l| if l.len() >= indent { &l[indent..] } else { "" }).collect();
        let joined = if rest.starts_with('|') { body.join("\n") } else { body.join(" ") };
        return FmValue::Str(joined.trim_end().to_string());
    }
    if rest.starts_with('[') && rest.ends_with(']') {
        return FmValue::List(split_flow(&rest[1..rest.len() - 1]).into_iter().map(|s| scalar(&s)).collect());
    }
    if !cont.is_empty() && !rest.starts_with(['"', '\'', '{']) {
        // Plain multi-line scalar: folded with spaces.
        let mut s = rest.to_string();
        for l in cont {
            if !l.trim().is_empty() {
                s.push(' ');
                s.push_str(l.trim());
            }
        }
        return FmValue::Str(s);
    }
    scalar(rest)
}

fn split_flow(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for c in s.chars() {
        match quote {
            Some(q) if c == q => {
                quote = None;
                cur.push(c)
            }
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                cur.push(c)
            }
            None if c == ',' => {
                out.push(cur.trim().to_string());
                cur.clear()
            }
            None => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out.retain(|s| !s.is_empty());
    out
}

fn scalar(s: &str) -> FmValue {
    let s = s.trim();
    if s.starts_with(['"', '\'']) {
        return FmValue::Str(unquote(s));
    }
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return FmValue::Null,
        "true" | "True" | "TRUE" => return FmValue::Bool(true),
        "false" | "False" | "FALSE" => return FmValue::Bool(false),
        _ => {}
    }
    if let Ok(i) = s.parse::<i64>()
        && !(s.len() > 1 && s.starts_with('0')) {
            return FmValue::Int(i);
        }
    if s.contains('.') && s.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') && s.matches('.').count() == 1
        && let Ok(f) = s.parse::<f64>() {
            return FmValue::Float(f);
        }
    FmValue::Str(s.to_string())
}

/// YAML for one JSON value (flow style for arrays/objects; strings quoted only when needed).
pub fn yaml_value(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => yaml_string(s, false),
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|i| match i {
                    Value::String(s) => yaml_string(s, true),
                    other => yaml_value(other),
                })
                .collect();
            format!("[{}]", parts.join(", "))
        }
        Value::Object(_) => v.to_string(),
    }
}

fn yaml_string(s: &str, in_flow: bool) -> String {
    let needs_quotes = s.is_empty()
        || s.trim() != s
        || s.contains('\n')
        || s.contains(": ")
        || s.contains(" #")
        || s.ends_with(':')
        || s.starts_with(['-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`'])
        || (in_flow && s.contains([',', '[', ']', '{', '}']))
        || !matches!(scalar(s), FmValue::Str(_));
    if needs_quotes { Value::String(s.to_string()).to_string() } else { s.to_string() }
}

fn valid_key(k: &str) -> bool {
    !k.is_empty() && !k.contains(['\n', ':', '#']) && k.trim() == k && !k.starts_with(['-', '[', '{', '"', '\''])
}

/// Applies `patch` (key → JSON value; `null` deletes the key) to the frontmatter of `text`,
/// creating the block when absent. Untouched keys and the body stay byte-identical.
pub fn apply_patch(text: &str, patch: &Map<String, Value>) -> Result<String, String> {
    for k in patch.keys() {
        if !valid_key(k) {
            return Err(format!("invalid frontmatter key `{k}`"));
        }
    }
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let Some(fm) = parse(text) else {
        let added: Vec<String> =
            patch.iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| format!("{k}: {}{nl}", yaml_value(v))).collect();
        if added.is_empty() {
            return Ok(text.to_string());
        }
        let bom = if text.starts_with('\u{FEFF}') { "\u{FEFF}" } else { "" };
        return Ok(format!("{bom}---{nl}{}---{nl}{}", added.concat(), &text[bom.len()..]));
    };
    let mut out = String::with_capacity(text.len() + 64);
    out.push_str(&text[..fm.inner.start]);
    let mut cursor = fm.inner.start;
    for e in &fm.entries {
        out.push_str(&text[cursor..e.lines.start]);
        cursor = e.lines.end;
        match patch.get(&e.key) {
            None => out.push_str(&text[e.lines.clone()]),
            Some(Value::Null) => {}
            Some(v) => {
                out.push_str(&format!("{}: {}{nl}", e.key, yaml_value(v)));
            }
        }
    }
    out.push_str(&text[cursor..fm.inner.end]);
    if !out.ends_with('\n') && fm.inner.end > fm.inner.start {
        out.push_str(nl);
    }
    for (k, v) in patch {
        if !v.is_null() && !fm.entries.iter().any(|e| &e.key == k) {
            out.push_str(&format!("{k}: {}{nl}", yaml_value(v)));
        }
    }
    out.push_str(&text[fm.inner.end..]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOTE: &str = "---\ntitle: \"План: Q4\"\ntags: [work, планы]\ndate: 2026-12-11\nauthors:\n  - Ann\n  - Bob\nmeta:\n  a: 1\n---\n# Body\ntext\n";

    #[test]
    fn parses_common_shapes() {
        let fm = parse(NOTE).unwrap();
        assert_eq!(fm.get("title"), Some(&FmValue::Str("План: Q4".into())));
        assert_eq!(fm.tags(), ["work", "планы"]);
        assert_eq!(fm.date(), NaiveDate::from_ymd_opt(2026, 12, 11));
        assert_eq!(fm.get("authors"), Some(&FmValue::List(vec![FmValue::Str("Ann".into()), FmValue::Str("Bob".into())])));
        assert!(matches!(fm.get("meta"), Some(FmValue::Raw(_))));
        assert_eq!(&NOTE[fm.range.end..], "# Body\ntext\n");
        assert_eq!(fm.to_json()["tags"], json!(["work", "планы"]));
    }

    #[test]
    fn absent_or_unclosed_is_none() {
        assert!(parse("# no fm\n---\n").is_none());
        assert!(parse("---\ntitle: x\n").is_none());
        assert!(parse("--- \ntitle: x\n---\n").is_some());
    }

    #[test]
    fn patch_keeps_untouched_bytes() {
        let p = json!({"tags": ["work", "планы", "q4"], "authors": null, "status": "done"});
        let out = apply_patch(NOTE, p.as_object().unwrap()).unwrap();
        assert_eq!(
            out,
            "---\ntitle: \"План: Q4\"\ntags: [work, планы, q4]\ndate: 2026-12-11\nmeta:\n  a: 1\nstatus: done\n---\n# Body\ntext\n"
        );
        let fm = parse(&out).unwrap();
        assert_eq!(fm.tags(), ["work", "планы", "q4"]);
    }

    #[test]
    fn patch_creates_block_and_quotes() {
        let p = json!({"title": "a: b", "n": 3, "flag": "true"});
        let out = apply_patch("body\n", p.as_object().unwrap()).unwrap();
        let fm = parse(&out).unwrap();
        assert_eq!(fm.get("title"), Some(&FmValue::Str("a: b".into())));
        assert_eq!(fm.get("n"), Some(&FmValue::Int(3)));
        assert_eq!(fm.get("flag"), Some(&FmValue::Str("true".into())));
        assert!(out.ends_with("---\nbody\n"));
        assert!(apply_patch("x", json!({"bad:key": 1}).as_object().unwrap()).is_err());
    }
}

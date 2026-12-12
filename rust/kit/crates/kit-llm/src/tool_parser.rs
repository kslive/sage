//! Streaming tool-call parser for the native local formats ([`ToolFormat`]): splits generated text
//! into visible text, reasoning (`<think>…</think>`), call starts (as soon as the name is known — UI
//! chips) and complete calls. Protocol markup never reaches [`ParseEvent::Text`]: calls that cannot
//! be parsed come out as [`ParseEvent::Malformed`] (raw text, for the repair round), stray protocol
//! tags are dropped. Byte-for-byte robust: no regexes over values (Qwen3-Coder values may contain `<`),
//! never panics on truncated / interleaved / repeated input.
use crate::chat::{ToolCall, ToolDef, ToolFormat};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Parser output.
#[derive(Clone, Debug, PartialEq)]
pub enum ParseEvent {
    /// Visible answer text (no protocol markup).
    Text(String),
    /// Model reasoning (`<think>` block).
    Reasoning(String),
    /// A call began and its tool name is known (`index` = call number in this generation).
    CallStart { index: u32, name: String },
    /// A complete call.
    Call(ToolCall),
    /// A call that could not be parsed (raw text between the call markers).
    Malformed(String),
}

const THINK_OPEN: &str = "<think>";
const THINK_CLOSE: &str = "</think>";
const XML_FUNCTION: &str = "<function=";
const XML_FUNCTION_END: &str = "</function>";
const XML_PARAM: &str = "<parameter=";
const XML_PARAM_END: &str = "</parameter>";

/// A parsed call: tool name + arguments.
type Parsed = (String, Map<String, Value>);

/// Protocol tags removed from visible text wherever they appear (any format).
const STRAY: [&str; 16] = [
    "<tool_call>",
    "<parameter=",
    "</tool_call>",
    "<tool_response>",
    "</tool_response>",
    "</function>",
    "</parameter>",
    "<|message_sep|>",
    "<|role_sep|>",
    "<|im_end|>",
    "<|im_start|>",
    "<|endoftext|>",
    "<think>",
    "</think>",
    "</s>",
    "<|function_call|>",
];

/// Names models copy from template examples instead of a real tool.
const PLACEHOLDER_NAMES: [&str; 7] =
    ["example_function_name", "function_name", "function-name", "<function-name>", "tool_name", "name", "func"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Text,
    Think,
    /// Inside a call; `bare` = Qwen3-Coder `<function=` without `<tool_call>` (ends at `</function>`).
    Call { bare: bool },
}

/// Streaming parser (see the module docs).
pub struct ToolCallParser {
    fmt: ToolFormat,
    state: State,
    buf: String,
    calls: u32,
    started: bool,
    /// Drop whitespace at the start of the next text (after a call / think block).
    trim_next: bool,
    /// Nothing visible emitted yet (a leading `<think>` opens reasoning).
    at_start: bool,
    /// Parameter types per tool (Qwen3-Coder values are untyped text).
    types: HashMap<String, Map<String, Value>>,
}

impl ToolCallParser {
    pub fn new(fmt: ToolFormat) -> Self {
        ToolCallParser {
            fmt,
            state: State::Text,
            buf: String::new(),
            calls: 0,
            started: false,
            trim_next: false,
            at_start: true,
            types: HashMap::new(),
        }
    }

    /// Converts Qwen3-Coder XML values with the tools' JSON Schemas (integer/number/boolean/array/
    /// object; strings stay as written) — the vLLM `qwen3coder` parser behaviour.
    pub fn with_tools(mut self, tools: &[ToolDef]) -> Self {
        for t in tools {
            if let Some(props) = t.parameters.get("properties").and_then(Value::as_object) {
                self.types.insert(t.name.clone(), props.clone());
            }
        }
        self
    }

    /// The prompt ended inside an open `<think>` block (Qwen3.5 with thinking on): text up to
    /// `</think>` is reasoning.
    pub fn in_thinking(mut self, on: bool) -> Self {
        if on {
            self.state = State::Think;
        }
        self
    }

    /// Feeds generated text; returns the events it completes.
    pub fn push(&mut self, text: &str) -> Vec<ParseEvent> {
        self.buf.push_str(text);
        let mut out = Vec::new();
        self.drain(&mut out, false);
        out
    }

    /// End of generation: flushes buffered text; an unterminated call is parsed if complete enough,
    /// else reported as [`ParseEvent::Malformed`].
    pub fn finish(&mut self) -> Vec<ParseEvent> {
        let mut out = Vec::new();
        self.drain(&mut out, true);
        match self.state {
            State::Text => {
                let rest = std::mem::take(&mut self.buf);
                // A held-back marker prefix ("<tool_ca") at the very end is truncated protocol; a
                // lone "<" is text.
                if rest == "<" {
                    self.emit_text(&rest, &mut out);
                }
            }
            State::Think => {
                let rest = std::mem::take(&mut self.buf);
                if !rest.is_empty() {
                    out.push(ParseEvent::Reasoning(rest));
                }
            }
            State::Call { .. } => {
                let body = std::mem::take(&mut self.buf);
                self.finish_call(&body, &mut out);
            }
        }
        self.state = State::Text;
        out
    }

    fn emit_text(&mut self, s: &str, out: &mut Vec<ParseEvent>) {
        let s = if self.trim_next { s.trim_start() } else { s };
        if s.is_empty() {
            return;
        }
        self.trim_next = false;
        if self.at_start && s.trim().is_empty() {
            // Leading whitespace before a possible `<think>` / call is kept back until real text.
        }
        self.at_start = false;
        if let Some(ParseEvent::Text(prev)) = out.last_mut() {
            prev.push_str(s);
        } else {
            out.push(ParseEvent::Text(s.to_owned()));
        }
    }

    fn drain(&mut self, out: &mut Vec<ParseEvent>, at_end: bool) {
        loop {
            match self.state {
                State::Text => {
                    if !self.drain_text(out) {
                        return;
                    }
                }
                State::Think => {
                    if let Some(pos) = self.buf.find(THINK_CLOSE) {
                        let reasoning = self.buf[..pos].to_owned();
                        self.buf.drain(..pos + THINK_CLOSE.len());
                        if !reasoning.is_empty() {
                            out.push(ParseEvent::Reasoning(reasoning));
                        }
                        self.state = State::Text;
                        self.trim_next = true;
                        self.at_start = false;
                        continue;
                    }
                    let keep = partial_suffix(&self.buf, THINK_CLOSE);
                    let cut = self.buf.len() - keep;
                    if cut > 0 {
                        let reasoning: String = self.buf.drain(..cut).collect();
                        out.push(ParseEvent::Reasoning(reasoning));
                    }
                    return;
                }
                State::Call { bare } => {
                    if !self.drain_call(bare, out, at_end) {
                        return;
                    }
                }
            }
        }
    }

    /// Markers that switch state or are dropped in text, by format.
    fn text_markers(&self) -> Vec<&'static str> {
        let mut m: Vec<&'static str> = vec![self.fmt.opener(), XML_FUNCTION];
        m.extend(STRAY.iter().copied().filter(|s| *s != self.fmt.opener()));
        m
    }

    /// Returns true when the state changed (drain again).
    fn drain_text(&mut self, out: &mut Vec<ParseEvent>) -> bool {
        let markers = self.text_markers();
        let mut search_from = 0;
        loop {
            let Some(rel) = self.buf[search_from..].find('<') else {
                let text = std::mem::take(&mut self.buf);
                self.emit_text(&text, out);
                return false;
            };
            let pos = search_from + rel;
            let tail = &self.buf[pos..];
            if let Some(&m) = markers.iter().find(|m| tail.starts_with(**m)) {
                let before: String = self.buf[..pos].to_owned();
                let leading_ws_only = before.trim().is_empty();
                self.buf.drain(..pos + m.len());
                if m == THINK_OPEN && self.at_start && leading_ws_only {
                    self.state = State::Think;
                    return true;
                }
                self.emit_text(&before, out);
                if m == self.fmt.opener() {
                    self.state = State::Call { bare: false };
                    self.started = false;
                    return true;
                }
                if m == XML_FUNCTION {
                    self.buf.insert_str(0, XML_FUNCTION);
                    self.state = State::Call { bare: true };
                    self.started = false;
                    return true;
                }
                // Stray protocol tag: dropped.
                search_from = 0;
                continue;
            }
            if markers.iter().any(|m| m.starts_with(tail)) {
                // Could become a marker: emit what precedes it, keep the rest.
                let before: String = self.buf.drain(..pos).collect();
                self.emit_text(&before, out);
                return false;
            }
            search_from = pos + 1;
        }
    }

    /// Returns true when the call ended (state is Text again).
    fn drain_call(&mut self, bare: bool, out: &mut Vec<ParseEvent>, at_end: bool) -> bool {
        if !self.started
            && let Some(name) = self.peek_name()
        {
            self.started = true;
            out.push(ParseEvent::CallStart { index: self.calls, name });
        }
        match self.fmt {
            ToolFormat::GigaChatFunctionCall => {
                let start = self.buf.len() - self.buf.trim_start().len();
                let body = &self.buf[start..];
                if body.is_empty() {
                    return false;
                }
                if !body.starts_with('{') {
                    // Not a JSON call: everything up to the end of the message is malformed.
                    if at_end {
                        return false;
                    }
                    if let Some(end) = body.find("<|message_sep|>") {
                        let raw = body[..end].to_owned();
                        self.buf.drain(..start + end);
                        self.end_call(out, Err(raw));
                        return true;
                    }
                    return false;
                }
                match json_object_end(body) {
                    Some(end) => {
                        let raw = body[..end].to_owned();
                        self.buf.drain(..start + end);
                        let parsed = parse_json_calls(&raw).and_then(|mut v| if v.len() == 1 { Ok(v.remove(0)) } else { Err(raw.clone()) });
                        self.end_call(out, parsed.map_err(|_| raw));
                        true
                    }
                    None => false,
                }
            }
            ToolFormat::HermesJson | ToolFormat::Qwen3CoderXml => {
                // The call ends at the first closer (or a new opener — the model forgot the closer)
                // after which the body is complete; earlier ones sit inside a value.
                let closer = if bare { XML_FUNCTION_END } else { "</tool_call>" };
                let opener = self.fmt.opener();
                let mut from = 0;
                let (raw, consume) = loop {
                    let c = self.buf[from..].find(closer).map(|p| (from + p, true));
                    let o = if bare { None } else { self.buf[from..].find(opener).map(|p| (from + p, false)) };
                    let (pos, is_closer) = match (c, o) {
                        (Some(c), Some(o)) => if o.0 < c.0 { o } else { c },
                        (Some(x), None) | (None, Some(x)) => x,
                        (None, None) => return false,
                    };
                    let body_end = if bare { pos + closer.len() } else { pos };
                    if body_complete(&self.buf[..body_end]) {
                        break (self.buf[..body_end].to_owned(), if is_closer { pos + closer.len() } else { pos });
                    }
                    from = pos + 1;
                };
                self.buf.drain(..consume);
                match self.parse_body(&raw) {
                    Ok(calls) => {
                        let n = calls.len();
                        for (i, c) in calls.into_iter().enumerate() {
                            self.end_call_one(out, c, i + 1 == n);
                        }
                    }
                    Err(raw) => self.end_call(out, Err(raw)),
                }
                true
            }
        }
    }

    fn parse_body(&self, raw: &str) -> Result<Vec<Parsed>, String> {
        match self.fmt {
            ToolFormat::Qwen3CoderXml => parse_xml_call(raw, &self.types).map(|c| vec![c]).or_else(|e| {
                // Qwen3.5 occasionally answers in Hermes JSON inside <tool_call>.
                parse_json_calls(raw).map_err(|_| e)
            }),
            ToolFormat::HermesJson => parse_json_calls(raw).or_else(|e| parse_xml_call(raw, &self.types).map(|c| vec![c]).map_err(|_| e)),
            ToolFormat::GigaChatFunctionCall => {
                parse_json_calls(raw).or_else(|e| parse_xml_call(raw, &self.types).map(|c| vec![c]).map_err(|_| e))
            }
        }
    }

    fn finish_call(&mut self, body: &str, out: &mut Vec<ParseEvent>) {
        if body.trim().is_empty() {
            self.end_call(out, Err(String::new()));
            return;
        }
        if !self.started
            && let Some(name) = name_of(body)
        {
            self.started = true;
            out.push(ParseEvent::CallStart { index: self.calls, name });
        }
        let body = body.trim_end().trim_end_matches("<|message_sep|>");
        match self.parse_body(body) {
            Ok(calls) => {
                let n = calls.len();
                for (i, c) in calls.into_iter().enumerate() {
                    self.end_call_one(out, c, i + 1 == n);
                }
            }
            Err(raw) => self.end_call(out, Err(raw)),
        }
    }

    fn end_call(&mut self, out: &mut Vec<ParseEvent>, r: Result<(String, Map<String, Value>), String>) {
        match r {
            Ok(c) => self.end_call_one(out, c, true),
            Err(raw) => {
                out.push(ParseEvent::Malformed(raw));
                self.calls += 1;
                self.state = State::Text;
                self.started = false;
                self.trim_next = true;
            }
        }
    }

    fn end_call_one(&mut self, out: &mut Vec<ParseEvent>, (name, arguments): (String, Map<String, Value>), last: bool) {
        if !self.started {
            out.push(ParseEvent::CallStart { index: self.calls, name: name.clone() });
        }
        out.push(ParseEvent::Call(ToolCall { id: format!("call_{}", self.calls), name, arguments }));
        self.calls += 1;
        self.started = false;
        if last {
            self.state = State::Text;
            self.trim_next = true;
            self.at_start = false;
        }
    }

    fn peek_name(&self) -> Option<String> {
        name_of(&self.buf)
    }
}

/// Tool name visible in a partial call body (XML `<function=NAME>` or JSON `"name": "NAME"`).
fn name_of(body: &str) -> Option<String> {
    if let Some(p) = body.find(XML_FUNCTION) {
        let rest = &body[p + XML_FUNCTION.len()..];
        let end = rest.find('>')?;
        let name = rest[..end].trim();
        return valid_name(name).then(|| name.to_owned());
    }
    let p = body.find("\"name\"")?;
    let rest = body[p + 6..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let end = rest.find('"')?;
    let name = &rest[..end];
    valid_name(name).then(|| name.to_owned())
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !PLACEHOLDER_NAMES.contains(&name)
}

/// Length of the longest suffix of `s` that is a proper prefix of `marker`.
fn partial_suffix(s: &str, marker: &str) -> usize {
    let max = marker.len().saturating_sub(1).min(s.len());
    (1..=max).rev().find(|&k| s.is_char_boundary(s.len() - k) && marker.starts_with(&s[s.len() - k..])).unwrap_or(0)
}

/// The text between a call's markers is a whole call (a closer before this point sits inside a value).
fn body_complete(body: &str) -> bool {
    let t = body.trim();
    if t.starts_with(XML_FUNCTION) {
        t.ends_with(XML_FUNCTION_END)
    } else if t.starts_with('{') {
        json_object_end(t).is_some()
    } else {
        true
    }
}

/// End (exclusive byte index) of the JSON object that starts at `s[0] == '{'`, string-aware.
fn json_object_end(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    for (i, b) in s.bytes().enumerate() {
        if in_str {
            match b {
                _ if esc => esc = false,
                b'\\' => esc = true,
                b'"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// One or more `{"name": …, "arguments": {…}}` objects (Hermes / GigaChat body).
fn parse_json_calls(raw: &str) -> Result<Vec<Parsed>, String> {
    let mut calls = Vec::new();
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let Some(start) = rest.find('{') else { break };
        if !rest[..start].trim().is_empty() && calls.is_empty() {
            return Err(raw.to_owned());
        }
        let obj = &rest[start..];
        let Some(end) = json_object_end(obj) else { return Err(raw.to_owned()) };
        let v: Value = serde_json::from_str(&obj[..end]).map_err(|_| raw.to_owned())?;
        calls.push(json_call(&v).ok_or_else(|| raw.to_owned())?);
        rest = obj[end..].trim_start_matches([',', ' ', '\n', '\r', '\t']);
    }
    if calls.is_empty() { Err(raw.to_owned()) } else { Ok(calls) }
}

fn json_call(v: &Value) -> Option<(String, Map<String, Value>)> {
    let o = v.as_object()?;
    let o = o.get("function").and_then(Value::as_object).unwrap_or(o);
    let name = o.get("name")?.as_str()?.trim();
    if !valid_name(name) {
        return None;
    }
    let args = match o.get("arguments").or_else(|| o.get("parameters")) {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) if s.trim().is_empty() => Map::new(),
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(m)) => m,
            _ => return None,
        },
        Some(_) => return None,
    };
    Some((name.to_owned(), args))
}

/// `<function=NAME>\n<parameter=K>\nV\n</parameter>…</function>` (closers may be missing at the end).
fn parse_xml_call(raw: &str, types: &HashMap<String, Map<String, Value>>) -> Result<(String, Map<String, Value>), String> {
    let err = || raw.to_owned();
    let p = raw.find(XML_FUNCTION).ok_or_else(err)?;
    if !raw[..p].trim().is_empty() {
        return Err(err());
    }
    let rest = &raw[p + XML_FUNCTION.len()..];
    let gt = rest.find('>').ok_or_else(err)?;
    let name = rest[..gt].trim();
    if !valid_name(name) {
        return Err(err());
    }
    let mut body = &rest[gt + 1..];
    if let Some(fe) = body.rfind(XML_FUNCTION_END) {
        if !body[fe + XML_FUNCTION_END.len()..].trim().is_empty() {
            return Err(err());
        }
        body = &body[..fe];
    }
    let schema = types.get(name);
    let mut args = Map::new();
    let mut cur = body;
    loop {
        let lead = cur.len() - cur.trim_start().len();
        cur = &cur[lead..];
        if cur.is_empty() {
            break;
        }
        let Some(after) = cur.strip_prefix(XML_PARAM) else { return Err(err()) };
        let gt = after.find('>').ok_or_else(err)?;
        let key = after[..gt].trim();
        if key.is_empty() || key.contains('<') {
            return Err(err());
        }
        let vstart = &after[gt + 1..];
        // JSON values (arrays / objects) may contain "</parameter>" inside strings: end them by
        // bracket matching when that lands right before the closer.
        let inner = vstart.strip_prefix('\n').unwrap_or(vstart);
        let json_end = (inner.starts_with('[') || inner.starts_with('{'))
            .then(|| json_object_end(inner))
            .flatten()
            .filter(|&e| inner[e..].trim_start_matches('\n').starts_with(XML_PARAM_END));
        let (value, next) = if let Some(e) = json_end {
            let close = e + inner[e..].find(XML_PARAM_END).unwrap_or(0);
            (&inner[..e], &inner[close + XML_PARAM_END.len()..])
        } else {
            match vstart.find(XML_PARAM_END) {
                Some(e) => (&vstart[..e], &vstart[e + XML_PARAM_END.len()..]),
                None => {
                    let e = vstart.find(XML_PARAM).unwrap_or(vstart.len());
                    (&vstart[..e], &vstart[e..])
                }
            }
        };
        let value = value.strip_prefix('\n').unwrap_or(value);
        let value = value.strip_suffix('\n').unwrap_or(value);
        let ty = schema.and_then(|s| s.get(key));
        args.insert(key.to_owned(), typed_value(value, ty));
        cur = next;
    }
    Ok((name.to_owned(), args))
}

/// vLLM `qwen3coder` `_convert_param_value`: by schema type; strings stay raw text.
fn typed_value(raw: &str, schema: Option<&Value>) -> Value {
    let ty = schema.and_then(|s| s.get("type"));
    let ty = match ty {
        Some(Value::String(t)) => t.as_str(),
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).find(|t| *t != "null").unwrap_or("string"),
        _ => "string",
    };
    let t = raw.trim();
    if t.eq_ignore_ascii_case("null") && ty != "string" {
        return Value::Null;
    }
    match ty {
        "integer" => t.parse::<i64>().map(Value::from).unwrap_or_else(|_| Value::String(raw.to_owned())),
        "number" => match t.parse::<i64>() {
            Ok(i) => Value::from(i),
            Err(_) => t.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or_else(|| Value::String(raw.to_owned())),
        },
        "boolean" => match t.to_ascii_lowercase().as_str() {
            "true" => Value::Bool(true),
            "false" => Value::Bool(false),
            _ => Value::String(raw.to_owned()),
        },
        "array" | "object" => serde_json::from_str(t).unwrap_or_else(|_| Value::String(raw.to_owned())),
        _ => Value::String(raw.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(fmt: ToolFormat, chunks: &[&str]) -> Vec<ParseEvent> {
        let mut p = ToolCallParser::new(fmt);
        let mut ev: Vec<ParseEvent> = chunks.iter().flat_map(|c| p.push(c)).collect();
        ev.extend(p.finish());
        ev
    }

    fn text(ev: &[ParseEvent]) -> String {
        ev.iter().filter_map(|e| if let ParseEvent::Text(t) = e { Some(t.as_str()) } else { None }).collect()
    }

    fn calls(ev: &[ParseEvent]) -> Vec<(String, Value)> {
        ev.iter()
            .filter_map(|e| if let ParseEvent::Call(c) = e { Some((c.name.clone(), Value::Object(c.arguments.clone()))) } else { None })
            .collect()
    }

    #[test]
    fn qwen35_xml_call_with_prose_and_lt_in_value() {
        let s = "Смотрю папку.\n\n<tool_call>\n<function=create_note>\n<parameter=path>\nWork/a.md\n</parameter>\n<parameter=content>\nif a < b && c </b> then\n</parameter>\n</function>\n</tool_call>";
        for split in [1usize, 3, 7, 1000] {
            let chunks: Vec<String> = s.chars().collect::<Vec<_>>().chunks(split).map(|c| c.iter().collect()).collect();
            let refs: Vec<&str> = chunks.iter().map(String::as_str).collect();
            let ev = run(ToolFormat::Qwen3CoderXml, &refs);
            assert_eq!(text(&ev), "Смотрю папку.\n\n");
            assert_eq!(calls(&ev), vec![("create_note".into(), json!({"path": "Work/a.md", "content": "if a < b && c </b> then"}))]);
            assert!(matches!(ev.iter().find(|e| matches!(e, ParseEvent::CallStart { .. })), Some(ParseEvent::CallStart { index: 0, .. })));
        }
    }

    #[test]
    fn xml_values_typed_by_schema() {
        let tool = ToolDef::new(
            "read",
            "",
            json!({"type": "object", "properties": {"path": {"type": "string"}, "offset_line": {"type": "integer"}, "all": {"type": "boolean"}, "tags": {"type": "array"}}}),
        );
        let mut p = ToolCallParser::new(ToolFormat::Qwen3CoderXml).with_tools(&[tool]);
        let mut ev = p.push("<tool_call>\n<function=read>\n<parameter=path>\n42\n</parameter>\n<parameter=offset_line>\n40\n</parameter>\n<parameter=all>\nTrue\n</parameter>\n<parameter=tags>\n[\"a\"]\n</parameter>\n</function>\n</tool_call>");
        ev.extend(p.finish());
        assert_eq!(calls(&ev), vec![("read".into(), json!({"path": "42", "offset_line": 40, "all": true, "tags": ["a"]}))]);
    }

    #[test]
    fn hermes_two_calls_and_trailing_text() {
        let ev = run(
            ToolFormat::HermesJson,
            &["<tool_call>\n{\"name\": \"list\", \"arguments\": {\"path\": \"Work\"}}\n</tool_call>\n<tool_", "call>\n{\"name\": \"read\", \"arguments\": \"{\\\"path\\\": \\\"a.md\\\"}\"}\n</tool_call>"],
        );
        assert_eq!(calls(&ev), vec![("list".into(), json!({"path": "Work"})), ("read".into(), json!({"path": "a.md"}))]);
        assert_eq!(text(&ev), "");
    }

    #[test]
    fn gigachat_bare_json_until_object_end() {
        let ev = run(ToolFormat::GigaChatFunctionCall, &["<|function_call|>{\"name\": \"list\", \"argu", "ments\": {\"path\": \"Work/W\"}}<|message_sep|>"]);
        assert_eq!(calls(&ev), vec![("list".into(), json!({"path": "Work/W"}))]);
        assert_eq!(text(&ev), "");
    }

    #[test]
    fn thinking_split() {
        let mut p = ToolCallParser::new(ToolFormat::Qwen3CoderXml).in_thinking(true);
        let mut ev = p.push("let me see</th");
        ev.extend(p.push("ink>\n\nAnswer"));
        ev.extend(p.finish());
        assert_eq!(ev, vec![ParseEvent::Reasoning("let me see".into()), ParseEvent::Text("Answer".into())]);
        let ev = run(ToolFormat::HermesJson, &["<think>\nhm\n</think>\n\nOk"]);
        assert_eq!(ev, vec![ParseEvent::Reasoning("\nhm\n".into()), ParseEvent::Text("Ok".into())]);
    }

    #[test]
    fn placeholders_and_truncation_are_malformed() {
        let ev = run(ToolFormat::Qwen3CoderXml, &["<tool_call>\n<function=example_function_name>\n<parameter=example_parameter_1>\nvalue_1\n</parameter>\n</function>\n</tool_call>"]);
        assert!(matches!(ev.as_slice(), [ParseEvent::Malformed(_)]), "{ev:?}");
        let ev = run(ToolFormat::HermesJson, &["<tool_call>\n{\"name\": <function-name>, \"arguments\": <args-json-object>}\n</tool_call>"]);
        assert!(matches!(ev.as_slice(), [ParseEvent::Malformed(_)]), "{ev:?}");
        let ev = run(ToolFormat::HermesJson, &["<tool_call>\n{\"name\": \"list\", \"argum"]);
        assert!(matches!(ev.as_slice(), [ParseEvent::CallStart { .. }, ParseEvent::Malformed(_)]), "{ev:?}");
        // Truncated after </function>: complete enough.
        let ev = run(ToolFormat::Qwen3CoderXml, &["<tool_call>\n<function=list>\n<parameter=path>\nW\n</parameter>\n</function>"]);
        assert_eq!(calls(&ev), vec![("list".into(), json!({"path": "W"}))]);
    }

    #[test]
    fn stray_markup_never_leaks() {
        let ev = run(ToolFormat::Qwen3CoderXml, &["a</tool_call>b<|im_end|>c <d"]);
        assert_eq!(text(&ev), "abc <d");
        let ev = run(ToolFormat::Qwen3CoderXml, &["x <function=list>\n<parameter=path>\nW\n</parameter>\n</function> y"]);
        assert_eq!(calls(&ev), vec![("list".into(), json!({"path": "W"}))]);
        assert_eq!(text(&ev), "x y");
    }

    /// Deterministic fuzz: random splits, truncations, duplicated / interleaved calls, prose, `<`
    /// in values, placeholders. Never panics; text never carries markup.
    #[test]
    fn fuzz_never_panics_never_leaks() {
        let pieces = [
            "Привет, смотрю.",
            "<tool_call>\n<function=list>\n<parameter=path>\nWork/W\n</parameter>\n</function>\n</tool_call>",
            "<tool_call>\n{\"name\": \"read\", \"arguments\": {\"path\": \"a<b>.md\"}}\n</tool_call>",
            "<|function_call|>{\"name\": \"search\", \"arguments\": {\"query\": \"}{\\\"\"}}",
            "<tool_call>\n<function=example_function_name>\n",
            " a < b ",
            "<think>hmm</think>",
            "</tool_call>",
            "<parameter=x>\n1\n</parameter>",
            "<|message_sep|>",
            "<tool_",
            "<function=edit>\n<parameter=old>\n</parameter",
            "{\"name\": \"x\"",
            "\n\n",
        ];
        let markup = ["<tool_call>", "</tool_call>", "<function=", "</function>", "</parameter>", "<|function_call|>", "<|message_sep|>", "<think>", "</think>"];
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for fmt in [ToolFormat::Qwen3CoderXml, ToolFormat::HermesJson, ToolFormat::GigaChatFunctionCall] {
            for _ in 0..3000 {
                let mut s = String::new();
                for _ in 0..1 + rnd(6) {
                    s.push_str(pieces[rnd(pieces.len())]);
                }
                let chars: Vec<char> = s.chars().collect();
                let cut = chars.len() - rnd(chars.len().min(20) + 1);
                let chars = &chars[..cut];
                let mut p = ToolCallParser::new(fmt);
                let mut ev = Vec::new();
                let mut i = 0;
                while i < chars.len() {
                    let n = 1 + rnd(9);
                    let chunk: String = chars[i..(i + n).min(chars.len())].iter().collect();
                    ev.extend(p.push(&chunk));
                    i += n;
                }
                ev.extend(p.finish());
                let t = text(&ev);
                for m in markup {
                    assert!(!t.contains(m), "{fmt:?} leaked {m:?} from {s:?}: {t:?}");
                }
            }
        }
    }
}

//! The app side of the server: [`ToolSet`] plus the small helpers every tool implementation
//! needs (outputs, errors, argument parsing, schema boilerplate). Ported from ember-rs
//! `crates/ember-mcp/src/tools.rs` (the generic parts; Ember's meeting tools stay in ember-mcp).

use serde_json::{Map, Value, json};

/// The tools an app exposes over MCP. The server calls it synchronously, one request at a time.
pub trait ToolSet {
    /// `instructions` of `initialize` / `server/discover`: what the server is for and how to use
    /// the tools (shown to the model).
    fn instructions(&self) -> String;

    /// `tools/list` entries (`name`, `title`, `description`, `inputSchema`, `annotations`), in a
    /// fixed order. A `tools/call` for a name not listed here is rejected with `-32602` before
    /// [`ToolSet::call`] runs.
    fn definitions(&self) -> Vec<Value>;

    /// Runs one listed tool. `Err` (bad argument values, missing data, access off, …) is reported
    /// to the model as a result with `isError: true`, so it can fix the call and retry.
    fn call(&self, name: &str, args: &Map<String, Value>) -> ToolResult;
}

/// Result of one tool call: text for the model plus optional structured JSON
/// (sent as `structuredContent`), an error flag (`isError`) and optional `_meta` for the host app
/// (never meant for the model).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    pub text: String,
    pub structured: Option<Value>,
    /// `isError: true` with structured data (e.g. candidates of an ambiguous path), so the model can
    /// fix the call. Plain errors use `Err(ToolError)`.
    pub is_error: bool,
    /// Result `_meta` (host-app data such as UI labels or change records).
    pub meta: Option<Value>,
}

impl ToolOutput {
    /// Plain text only.
    pub fn text(text: impl Into<String>) -> ToolOutput {
        ToolOutput { text: text.into(), structured: None, is_error: false, meta: None }
    }

    /// A JSON payload, sent both as a compact text block and as `structuredContent` (identical).
    pub fn json(v: Value) -> ToolOutput {
        ToolOutput { text: v.to_string(), structured: Some(v), is_error: false, meta: None }
    }

    /// Model text + separate `structuredContent`.
    pub fn with_structured(text: impl Into<String>, structured: Value) -> ToolOutput {
        ToolOutput { text: text.into(), structured: Some(structured), is_error: false, meta: None }
    }

    /// An `isError: true` result carrying structured data.
    pub fn error(text: impl Into<String>, structured: Option<Value>) -> ToolOutput {
        ToolOutput { text: text.into(), structured, is_error: true, meta: None }
    }

    /// Sets the result `_meta`.
    pub fn with_meta(mut self, meta: Value) -> ToolOutput {
        self.meta = Some(meta);
        self
    }
}

/// The MCP `CallToolResult` of a tool result: `{content:[{type:"text",text}], isError,
/// structuredContent?, _meta?}`. Shared by [`crate::Server`] and [`crate::Dispatcher`].
pub fn call_result(r: ToolResult) -> Value {
    match r {
        Ok(out) => {
            let mut v = json!({"content": [{"type": "text", "text": out.text}], "isError": out.is_error});
            if let Some(s) = out.structured {
                v["structuredContent"] = s;
            }
            if let Some(m) = out.meta {
                v["_meta"] = m;
            }
            v
        }
        Err(e) => json!({"content": [{"type": "text", "text": e.0}], "isError": true}),
    }
}

/// A tool-execution error (reported to the model with `isError: true`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolError(pub String);

impl ToolError {
    pub fn new(msg: impl Into<String>) -> ToolError {
        ToolError(msg.into())
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ToolError {}

pub type ToolResult = Result<ToolOutput, ToolError>;

/// Typed, model-tolerant access to a call's `arguments` object.
#[derive(Clone, Copy)]
pub struct Args<'a>(pub &'a Map<String, Value>);

impl<'a> Args<'a> {
    pub fn new(args: &'a Map<String, Value>) -> Args<'a> {
        Args(args)
    }

    /// Rejects keys outside `allowed` (names them and lists the allowed ones).
    pub fn check(&self, allowed: &[&str]) -> Result<(), ToolError> {
        for k in self.0.keys() {
            if !allowed.contains(&k.as_str()) {
                return Err(ToolError(format!("unknown argument `{k}`; allowed: {}", allowed.join(", "))));
            }
        }
        Ok(())
    }

    /// Trimmed string; missing, `null` and blank → `None`.
    pub fn str(&self, k: &str) -> Result<Option<&'a str>, ToolError> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.trim())),
            Some(_) => Err(ToolError(format!("`{k}` must be a string"))),
        }
    }

    /// Like [`Args::str`] but missing / blank is an error.
    pub fn required_str(&self, k: &str) -> Result<&'a str, ToolError> {
        self.str(k)?.ok_or_else(|| ToolError(format!("`{k}` is required")))
    }

    /// Non-negative integer; integral floats and numeric strings are accepted (models often
    /// quote numbers or send `3.0`).
    pub fn uint(&self, k: &str) -> Result<Option<u64>, ToolError> {
        let bad = || ToolError(format!("`{k}` must be a non-negative integer"));
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Number(n)) => n
                .as_u64()
                .or_else(|| n.as_f64().filter(|f| *f >= 0.0 && f.fract() == 0.0).map(|f| f as u64))
                .map(Some)
                .ok_or_else(bad),
            Some(Value::String(s)) => s.trim().parse().map(Some).map_err(|_| bad()),
            Some(_) => Err(bad()),
        }
    }

    /// `limit`, clamped to `1..=max`; `default` when absent.
    pub fn limit(&self, default: usize, max: usize) -> Result<usize, ToolError> {
        Ok(self.uint("limit")?.map(|v| (v.min(usize::MAX as u64) as usize).clamp(1, max)).unwrap_or(default))
    }

    /// `offset` (pagination), 0 when absent.
    pub fn offset(&self) -> Result<usize, ToolError> {
        Ok(self.uint("offset")?.unwrap_or(0) as usize)
    }
}

/// `{"type":"object","properties":…,"required":…,"additionalProperties":false}`.
pub fn object_schema(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required, "additionalProperties": false})
}

/// `limit` / `offset` schema properties for paged tools (merge into the tool's `properties`).
pub fn page_props() -> Value {
    json!({
        "limit": {"type": "integer", "minimum": 1},
        "offset": {"type": "integer", "minimum": 0, "description": "Skip this many results (from `next_offset`)"}
    })
}

/// Annotations of a local, read-only, idempotent tool.
pub fn read_only_annotations() -> Value {
    json!({"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(v: Value) -> Map<String, Value> {
        let Value::Object(m) = v else { panic!("object") };
        m
    }

    #[test]
    fn strings() {
        let m = map(json!({"a": "  x ", "b": "   ", "c": null, "d": 3}));
        let a = Args::new(&m);
        assert_eq!(a.str("a").unwrap(), Some("x"));
        assert_eq!(a.str("b").unwrap(), None);
        assert_eq!(a.str("c").unwrap(), None);
        assert_eq!(a.str("zz").unwrap(), None);
        assert_eq!(a.str("d").unwrap_err().0, "`d` must be a string");
        assert_eq!(a.required_str("a").unwrap(), "x");
        assert_eq!(a.required_str("b").unwrap_err().0, "`b` is required");
    }

    #[test]
    fn unsigned_integers() {
        let m = map(json!({"n": 5, "f": 3.0, "s": " 7 ", "neg": -3, "frac": 1.5, "word": "ten", "b": true}));
        let a = Args::new(&m);
        assert_eq!(a.uint("n").unwrap(), Some(5));
        assert_eq!(a.uint("f").unwrap(), Some(3));
        assert_eq!(a.uint("s").unwrap(), Some(7));
        assert_eq!(a.uint("missing").unwrap(), None);
        for k in ["neg", "frac", "word", "b"] {
            assert_eq!(a.uint(k).unwrap_err().0, format!("`{k}` must be a non-negative integer"));
        }
    }

    #[test]
    fn limit_and_offset() {
        let none = Map::new();
        assert_eq!(Args::new(&none).limit(20, 200).unwrap(), 20);
        assert_eq!(Args::new(&none).offset().unwrap(), 0);
        let m = map(json!({"limit": 0, "offset": "40"}));
        assert_eq!(Args::new(&m).limit(20, 200).unwrap(), 1, "clamped up to 1");
        assert_eq!(Args::new(&m).offset().unwrap(), 40);
        let m = map(json!({"limit": 1_000_000}));
        assert_eq!(Args::new(&m).limit(20, 200).unwrap(), 200, "clamped down to max");
        let m = map(json!({"limit": -1}));
        assert!(Args::new(&m).limit(20, 200).is_err());
    }

    #[test]
    fn unknown_arguments() {
        let m = map(json!({"query": "x", "color": "red"}));
        let e = Args::new(&m).check(&["query", "limit"]).unwrap_err();
        assert_eq!(e.0, "unknown argument `color`; allowed: query, limit");
        assert!(Args::new(&m).check(&["query", "color"]).is_ok());
    }

    #[test]
    fn schema_helpers() {
        let s = object_schema(json!({"q": {"type": "string"}}), &["q"]);
        assert_eq!(s["type"], "object");
        assert_eq!(s["required"], json!(["q"]));
        assert_eq!(s["additionalProperties"], false);
        assert_eq!(page_props()["offset"]["minimum"], 0);
        assert_eq!(read_only_annotations()["readOnlyHint"], true);
        assert_eq!(ToolOutput::json(json!({"a": 1})).text, r#"{"a":1}"#);
        assert_eq!(ToolOutput::text("hi").structured, None);
    }
}

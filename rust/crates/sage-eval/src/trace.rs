//! What a driver records for one turn. Traces of replica runs keep text (synthetic); owner-clone traces are redacted
//! to paths and metrics (`redact`) before they are written anywhere.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ToolCallRec {
    pub id: String,
    pub name: String,
    pub args: Value,
    /// Passed `ToolRegistry::validate` (schema + coercion). Invalid calls never execute.
    pub valid: bool,
    /// `ToolError` variant name when the call failed (`NotFound`, `Ambiguous`, `InvalidArgs`, …).
    pub error: Option<String>,
    /// Vault paths the call resolved to / acted on (from the outcome).
    pub paths: Vec<String>,
    /// For calls with path arguments: every path argument resolved (or is a valid creation target).
    pub path_ok: Option<bool>,
    /// Outcome was `NeedsConfirmation`.
    pub needs_confirmation: bool,
    /// Served from the repeated-call cache.
    pub cached: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ConfirmRec {
    pub id: String,
    pub op: String,
    pub paths: Vec<String>,
    pub approved: bool,
    pub at_ms: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UndoRec {
    pub ok: bool,
    pub restored: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TurnTrace {
    pub user: String,
    /// Visible (sanitised) answer text.
    pub answer: String,
    pub reasoning_chars: usize,
    pub tool_calls: Vec<ToolCallRec>,
    pub confirms: Vec<ConfirmRec>,
    /// Typed agent error (`AgentError` debug name) if the turn ended with one.
    pub error: Option<String>,
    /// Enter → first visible event (thinking indicator, tool chip or text).
    pub first_event_ms: Option<u64>,
    pub first_text_ms: Option<u64>,
    pub total_ms: u64,
    /// Paths reported as changed by the runtime (`Done.changes`).
    pub changes: Vec<String>,
    pub undo: Option<UndoRec>,
    /// Engine-side stats when available (prefill/reused tokens, steps).
    #[serde(default)]
    pub stats: Value,
}

impl TurnTrace {
    /// Drops all free text (answers, user text, content-like tool args); keeps paths, names, numbers, flags.
    pub fn redact(&mut self) {
        self.answer = format!("[redacted: {} chars]", self.answer.chars().count());
        self.user = "[redacted]".into();
        for c in &mut self.tool_calls {
            c.args = redact_args(&c.args);
        }
    }
}

const PATH_KEYS: &[&str] = &["path", "paths", "to_folder", "new_name", "dir", "folder", "under", "target"];

fn redact_args(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| {
                    let keep = PATH_KEYS.contains(&k.as_str()) || !matches!(v, Value::String(_) | Value::Array(_));
                    (k.clone(), if keep { v.clone() } else { Value::String("[redacted]".into()) })
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_keeps_paths_only() {
        let mut t = TurnTrace {
            user: "secret question".into(),
            answer: "secret answer".into(),
            tool_calls: vec![ToolCallRec {
                name: "edit".into(),
                args: serde_json::json!({"path": "A/b.md", "edits": [{"old": "x", "new": "y"}], "replace_all": false}),
                ..Default::default()
            }],
            ..Default::default()
        };
        t.redact();
        let s = serde_json::to_string(&t).unwrap();
        assert!(!s.contains("secret") && s.contains("A/b.md") && !s.contains("\"old\""));
    }
}

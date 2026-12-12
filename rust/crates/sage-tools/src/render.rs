//! One catalog, rendered per backend: MCP `tools/list`, OpenAI `tools` (DeepSeek/GLM), chat-template
//! `tools` for local models (short descriptions).

use serde_json::{Value, json};

use crate::types::{ToolClass, ToolSpec};

fn title(name: &str) -> String {
    let mut s = name.replace('_', " ");
    if let Some(f) = s.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    s
}

/// MCP tool definition (`name`, `title`, `description`, `inputSchema`, `annotations`).
pub fn mcp_tool(s: &ToolSpec) -> Value {
    json!({
        "name": s.name,
        "title": title(s.name),
        "description": s.description,
        "inputSchema": s.params,
        "annotations": {
            "title": title(s.name),
            "readOnlyHint": s.class == ToolClass::Read,
            "destructiveHint": s.class == ToolClass::Destructive,
            "idempotentHint": s.class == ToolClass::Read,
            "openWorldHint": false,
        },
    })
}

/// MCP `tools/list` entries.
pub fn mcp(specs: &[&ToolSpec]) -> Value {
    Value::Array(specs.iter().map(|s| mcp_tool(s)).collect())
}

/// OpenAI-compatible `tools` (`{type:"function", function:{name, description, parameters}}`).
pub fn openai(specs: &[&ToolSpec]) -> Value {
    Value::Array(
        specs
            .iter()
            .map(|s| json!({"type": "function", "function": {"name": s.name, "description": s.description, "parameters": s.params}}))
            .collect(),
    )
}

/// Chat-template `tools` for local models (Qwen3.5/Qwen3/GigaChat): same shape as OpenAI, one-line
/// descriptions, parameter descriptions kept short.
pub fn template_tools(specs: &[&ToolSpec]) -> Value {
    Value::Array(
        specs
            .iter()
            .map(|s| json!({"type": "function", "function": {"name": s.name, "description": s.summary, "parameters": s.params}}))
            .collect(),
    )
}

/// OpenAI/MCP definitions converted back from an MCP definition (providers that only see
/// `tools/list` output use this to build their native format).
pub fn openai_from_mcp(def: &Value) -> Value {
    json!({"type": "function", "function": {"name": def["name"], "description": def["description"], "parameters": def["inputSchema"]}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::specs::catalog;

    #[test]
    fn shapes() {
        let specs: Vec<&ToolSpec> = catalog().iter().collect();
        let m = mcp(&specs);
        assert_eq!(m.as_array().unwrap().len(), 23);
        assert_eq!(m[0]["name"], "get_context");
        assert_eq!(m[0]["inputSchema"]["type"], "object");
        let o = openai(&specs);
        assert_eq!(o[3]["function"]["name"], "read");
        assert_eq!(o[3]["type"], "function");
        let t = template_tools(&specs);
        assert!(t[3]["function"]["description"].as_str().unwrap().len() < 100);
        assert_eq!(openai_from_mcp(&m[3]), o[3]);
        let del = specs.iter().position(|s| s.name == "delete").unwrap();
        assert_eq!(m[del]["annotations"]["destructiveHint"], true);
    }
}

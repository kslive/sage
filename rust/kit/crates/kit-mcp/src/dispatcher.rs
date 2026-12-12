//! In-process MCP: the same JSON-RPC shapes as [`crate::Server`] without stdio or serialization,
//! for apps whose own agent runtime is the MCP client (Sage's internal tool layer).
//!
//! Stateless: no `initialize` handshake is required. A request carrying
//! `_meta["io.modelcontextprotocol/protocolVersion"]` gets the modern-era decorations
//! (`resultType`, `_meta[…/serverInfo]`, `ttlMs`/`cacheScope` on lists) exactly as the stdio server;
//! requests without it get plain results. The tool catalog (`definitions()`) is read once at
//! construction — build a new dispatcher when the catalog changes.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::server::{
    INVALID_PARAMS, INVALID_REQUEST, LEGACY_VERSIONS, LIST_TTL_MS, META_SERVER_INFO, META_VERSION, METHOD_NOT_FOUND,
    MODERN_VERSIONS, ServerInfo, UNSUPPORTED_PROTOCOL_VERSION, all_versions, error_response,
};
use crate::tools::{ToolSet, call_result};

/// A JSON-RPC error (`code`, `message`, optional `data`).
#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> RpcError {
        RpcError { code, message: message.into(), data: None }
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

pub struct Dispatcher<T: ToolSet> {
    info: Value,
    tools: T,
    definitions: Vec<Value>,
    names: HashSet<String>,
}

impl<T: ToolSet> Dispatcher<T> {
    pub fn new(info: ServerInfo, tools: T) -> Dispatcher<T> {
        let definitions = tools.definitions();
        let names = definitions.iter().filter_map(|d| d["name"].as_str().map(str::to_string)).collect();
        Dispatcher { info: json!({"name": info.name, "title": info.title, "version": info.version}), tools, definitions, names }
    }

    pub fn tools(&self) -> &T {
        &self.tools
    }

    /// The `tools/list` entries (cached at construction).
    pub fn definitions(&self) -> &[Value] {
        &self.definitions
    }

    /// Fast path of `tools/call`: `name` + `arguments` (object or `null`) → the `CallToolResult`
    /// value. Unknown tool / non-object arguments → `-32602`.
    pub fn call_value(&self, name: &str, args: &Value) -> Result<Value, RpcError> {
        let empty = Map::new();
        let args = match args {
            Value::Null => &empty,
            Value::Object(a) => a,
            _ => return Err(RpcError::new(INVALID_PARAMS, "Invalid params: `arguments` must be an object")),
        };
        if !self.names.contains(name) {
            return Err(RpcError::new(INVALID_PARAMS, format!("Unknown tool: {name}")));
        }
        Ok(call_result(self.tools.call(name, args)))
    }

    /// One JSON-RPC request object → its response (`None` for notifications and client responses).
    pub fn handle(&self, req: &Value) -> Option<Value> {
        let Value::Object(obj) = req else {
            return Some(error_response(Value::Null, INVALID_REQUEST, "Invalid Request: expected a JSON-RPC object", None));
        };
        let id = obj.get("id").cloned();
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(error_response(id.unwrap_or(Value::Null), INVALID_REQUEST, "Invalid Request: jsonrpc must be \"2.0\"", None));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return if obj.contains_key("result") || obj.contains_key("error") {
                None
            } else {
                Some(error_response(id.unwrap_or(Value::Null), INVALID_REQUEST, "Invalid Request: missing method", None))
            };
        };
        let id = id?;
        if !(id.is_string() || id.is_i64() || id.is_u64()) {
            return Some(error_response(Value::Null, INVALID_REQUEST, "Invalid Request: id must be a string or an integer", None));
        }
        let params = match obj.get("params") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(p)) => p.clone(),
            Some(_) => return Some(error_response(id, INVALID_PARAMS, "Invalid params: params must be an object", None)),
        };
        Some(match self.dispatch(method, &params) {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(e) => error_response(id, e.code, &e.message, e.data),
        })
    }

    /// `Ok(true)` = modern era requested (validated version), `Ok(false)` = plain.
    fn modern(&self, params: &Map<String, Value>) -> Result<bool, RpcError> {
        match params.get("_meta").and_then(|m| m.get(META_VERSION)).and_then(Value::as_str) {
            None => Ok(false),
            Some(v) if MODERN_VERSIONS.contains(&v) => Ok(true),
            Some(v) => Err(RpcError {
                code: UNSUPPORTED_PROTOCOL_VERSION,
                message: "Unsupported protocol version".into(),
                data: Some(json!({"supported": all_versions(), "requested": v})),
            }),
        }
    }

    fn finish(&self, modern: bool, mut result: Value, cacheable: bool) -> Value {
        if modern {
            result["resultType"] = json!("complete");
            match result.get_mut("_meta") {
                Some(Value::Object(m)) => {
                    m.insert(META_SERVER_INFO.into(), self.info.clone());
                }
                _ => result["_meta"] = json!({META_SERVER_INFO: self.info}),
            }
            if cacheable {
                result["ttlMs"] = json!(LIST_TTL_MS);
                result["cacheScope"] = json!("private");
            }
        }
        result
    }

    fn dispatch(&self, method: &str, params: &Map<String, Value>) -> Result<Value, RpcError> {
        match method {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
                let version = if LEGACY_VERSIONS.contains(&requested) { requested } else { LEGACY_VERSIONS[0] };
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": self.info,
                    "instructions": self.tools.instructions(),
                }))
            }
            "server/discover" => {
                let modern = self.modern(params)?;
                Ok(self.finish(
                    modern,
                    json!({
                        "supportedVersions": all_versions(),
                        "capabilities": {"tools": {"listChanged": false}},
                        "instructions": self.tools.instructions(),
                    }),
                    true,
                ))
            }
            "ping" => Ok(json!({})),
            "tools/list" => {
                let modern = self.modern(params)?;
                Ok(self.finish(modern, json!({"tools": self.definitions}), true))
            }
            "tools/call" => {
                let modern = self.modern(params)?;
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return Err(RpcError::new(INVALID_PARAMS, "Invalid params: `name` is required"));
                };
                let args = params.get("arguments").unwrap_or(&Value::Null);
                let result = self.call_value(name, args)?;
                Ok(self.finish(modern, result, false))
            }
            _ => Err(RpcError::new(METHOD_NOT_FOUND, format!("Method not found: {method}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{ToolError, ToolOutput, ToolResult, object_schema};

    struct Tools;
    impl ToolSet for Tools {
        fn instructions(&self) -> String {
            "test tools".into()
        }
        fn definitions(&self) -> Vec<Value> {
            vec![
                json!({"name": "echo", "description": "echo", "inputSchema": object_schema(json!({"text": {"type": "string"}}), &["text"])}),
                json!({"name": "rich", "description": "rich", "inputSchema": object_schema(json!({}), &[])}),
                json!({"name": "fail", "description": "fail", "inputSchema": object_schema(json!({}), &[])}),
            ]
        }
        fn call(&self, name: &str, args: &Map<String, Value>) -> ToolResult {
            match name {
                "echo" => Ok(ToolOutput::text(args.get("text").and_then(Value::as_str).unwrap_or(""))),
                "rich" => Ok(ToolOutput::error("ambiguous", Some(json!({"candidates": ["a", "b"]}))).with_meta(json!({"app/chip": "x"}))),
                _ => Err(ToolError::new("boom")),
            }
        }
    }

    fn d() -> Dispatcher<Tools> {
        Dispatcher::new(ServerInfo::new("t", "Test", "1"), Tools)
    }

    #[test]
    fn list_and_call_plain() {
        let d = d();
        let r = d.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})).unwrap();
        assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 3);
        assert!(r["result"].get("resultType").is_none());
        let r = d
            .handle(&json!({"jsonrpc": "2.0", "id": "a", "method": "tools/call", "params": {"name": "echo", "arguments": {"text": "hi"}}}))
            .unwrap();
        assert_eq!(r["result"], json!({"content": [{"type": "text", "text": "hi"}], "isError": false}));
    }

    #[test]
    fn modern_decorations_keep_tool_meta() {
        let r = d()
            .handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "rich", "_meta": {META_VERSION: "2026-07-28"}}}))
            .unwrap();
        let res = &r["result"];
        assert_eq!(res["isError"], true);
        assert_eq!(res["structuredContent"]["candidates"], json!(["a", "b"]));
        assert_eq!(res["_meta"]["app/chip"], "x");
        assert_eq!(res["_meta"][META_SERVER_INFO]["name"], "t");
        assert_eq!(res["resultType"], "complete");
    }

    #[test]
    fn errors() {
        let d = d();
        let r = d.handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "nope"}})).unwrap();
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
        let r = d.handle(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "echo", "arguments": [1]}})).unwrap();
        assert_eq!(r["error"]["code"], INVALID_PARAMS);
        let r = d.handle(&json!({"jsonrpc": "2.0", "id": 5, "method": "resources/list"})).unwrap();
        assert_eq!(r["error"]["code"], METHOD_NOT_FOUND);
        let r = d.handle(&json!({"jsonrpc": "2.0", "id": 6, "method": "tools/list", "params": {"_meta": {META_VERSION: "1999-01-01"}}})).unwrap();
        assert_eq!(r["error"]["code"], UNSUPPORTED_PROTOCOL_VERSION);
        assert!(d.handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
        let r = d.handle(&json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "fail"}})).unwrap();
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(d.call_value("echo", &json!({"text": "x"})).unwrap()["content"][0]["text"], "x");
        assert_eq!(d.call_value("zzz", &Value::Null).unwrap_err().code, INVALID_PARAMS);
    }
}

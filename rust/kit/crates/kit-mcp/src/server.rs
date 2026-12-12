//! MCP over stdio: newline-delimited JSON-RPC 2.0, dual-era (MCP spec "Versioning: Backward
//! Compatibility"):
//!
//! * modern `2026-07-28` — stateless; every request carries
//!   `_meta["io.modelcontextprotocol/protocolVersion"]`; `server/discover`; results carry
//!   `resultType` and `_meta["io.modelcontextprotocol/serverInfo"]`; list results carry
//!   `ttlMs` / `cacheScope`; an unknown version gets `UnsupportedProtocolVersionError` (-32022);
//! * legacy `2025-11-25` / `2025-06-18` / `2025-03-26` / `2024-11-05` — `initialize` handshake,
//!   then plain results.
//!
//! The server is synchronous: one request at a time, in order (tools are expected to be fast
//! local operations). Ported from ember-rs `crates/ember-mcp/src/server.rs`.

use std::io::{BufRead, Write};

use serde_json::{Map, Value, json};

use crate::tools::{ToolSet, call_result};

pub const MODERN_VERSIONS: &[&str] = &["2026-07-28"];
pub const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
pub const META_SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";

pub const PARSE_ERROR: i64 = -32700;
pub const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32022;

/// `ttlMs` of cacheable modern results (`tools/list`, `server/discover`): the catalog is fixed
/// per binary.
pub const LIST_TTL_MS: u64 = 3_600_000;

/// `serverInfo` / `_meta[…/serverInfo]` of every response, injected by the app's binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerInfo {
    /// Short machine name, e.g. `"sage"`.
    pub name: String,
    /// Human title, e.g. `"Sage notes"`.
    pub title: String,
    /// The binary's version (usually its `CARGO_PKG_VERSION`).
    pub version: String,
}

impl ServerInfo {
    pub fn new(name: impl Into<String>, title: impl Into<String>, version: impl Into<String>) -> ServerInfo {
        ServerInfo { name: name.into(), title: title.into(), version: version.into() }
    }

    fn to_json(&self) -> Value {
        json!({"name": self.name, "title": self.title, "version": self.version})
    }
}

/// Every version the server speaks, modern first.
pub fn all_versions() -> Vec<&'static str> {
    MODERN_VERSIONS.iter().chain(LEGACY_VERSIONS).copied().collect()
}

/// A JSON-RPC error response.
pub fn error_response(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({"code": code, "message": message});
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": e})
}

type RpcError = (i64, String, Option<Value>);

enum Era {
    Modern,
    Legacy,
}

pub struct Server<T: ToolSet> {
    info: Value,
    tools: T,
    /// Version agreed by a legacy `initialize`, if the client used one.
    legacy: Option<String>,
}

impl<T: ToolSet> Server<T> {
    pub fn new(info: ServerInfo, tools: T) -> Server<T> {
        Server { info: info.to_json(), tools, legacy: None }
    }

    pub fn tools(&self) -> &T {
        &self.tools
    }

    /// Serves the process's stdin/stdout until EOF. A broken pipe (the client went away) is a
    /// normal shutdown → `Ok`.
    pub fn serve_stdio(&mut self) -> std::io::Result<()> {
        match self.run(std::io::stdin().lock(), std::io::stdout().lock()) {
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
            r => r,
        }
    }

    /// Serves `input` until EOF, writing one response line per request to `output`.
    pub fn run(&mut self, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        for line in input.split(b'\n') {
            let line = line?;
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            if let Some(resp) = self.handle_line(text) {
                let mut s = resp.to_string();
                s.push('\n');
                output.write_all(s.as_bytes())?;
                output.flush()?;
            }
        }
        Ok(())
    }

    /// One incoming line → the response (None for notifications and client responses).
    pub fn handle_line(&mut self, line: &str) -> Option<Value> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return Some(error_response(Value::Null, PARSE_ERROR, &format!("Parse error: {e}"), None)),
        };
        let Value::Object(obj) = msg else {
            return Some(error_response(Value::Null, INVALID_REQUEST, "Invalid Request: expected one JSON-RPC object per line", None));
        };
        let id = obj.get("id").cloned();
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Some(error_response(id.unwrap_or(Value::Null), INVALID_REQUEST, "Invalid Request: jsonrpc must be \"2.0\"", None));
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            // A response from the client (we never send requests) — nothing to do.
            return if obj.contains_key("result") || obj.contains_key("error") {
                None
            } else {
                Some(error_response(id.unwrap_or(Value::Null), INVALID_REQUEST, "Invalid Request: missing method", None))
            };
        };
        let Some(id) = id else {
            return None; // notification: notifications/initialized, notifications/cancelled, …
        };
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
            Err((code, message, data)) => error_response(id, code, &message, data),
        })
    }

    /// The era of one request: explicit `_meta` version → modern (validated); otherwise legacy
    /// once `initialize` ran, else modern-latest (lenient for hand-typed requests).
    fn era(&self, params: &Map<String, Value>) -> Result<Era, RpcError> {
        let requested = params.get("_meta").and_then(|m| m.get(META_VERSION)).and_then(Value::as_str);
        match requested {
            Some(v) if MODERN_VERSIONS.contains(&v) => Ok(Era::Modern),
            Some(v) => Err((
                UNSUPPORTED_PROTOCOL_VERSION,
                "Unsupported protocol version".into(),
                Some(json!({"supported": all_versions(), "requested": v})),
            )),
            None if self.legacy.is_some() => Ok(Era::Legacy),
            None => Ok(Era::Modern),
        }
    }

    fn finish(&self, era: &Era, mut result: Value, cacheable: bool) -> Value {
        if let Era::Modern = era {
            result["resultType"] = json!("complete");
            match result.get_mut("_meta") {
                // Keep a tool result's own `_meta`, add the server info next to it.
                Some(Value::Object(m)) => {
                    m.insert(META_SERVER_INFO.into(), self.info.clone());
                }
                _ => result["_meta"] = json!({META_SERVER_INFO: self.info}),
            }
            if cacheable {
                // Tool catalog is fixed per binary; results may contain private data → private.
                result["ttlMs"] = json!(LIST_TTL_MS);
                result["cacheScope"] = json!("private");
            }
        }
        result
    }

    fn dispatch(&mut self, method: &str, params: &Map<String, Value>) -> Result<Value, RpcError> {
        match method {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
                let version = if LEGACY_VERSIONS.contains(&requested) { requested } else { LEGACY_VERSIONS[0] };
                self.legacy = Some(version.to_string());
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": self.info,
                    "instructions": self.tools.instructions(),
                }))
            }
            "server/discover" => {
                let era = self.era(params)?;
                Ok(self.finish(
                    &era,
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
                let era = self.era(params)?;
                Ok(self.finish(&era, json!({"tools": self.tools.definitions()}), true))
            }
            "tools/call" => {
                let era = self.era(params)?;
                let Some(name) = params.get("name").and_then(Value::as_str) else {
                    return Err((INVALID_PARAMS, "Invalid params: `name` is required".into(), None));
                };
                let empty = Map::new();
                let args = match params.get("arguments") {
                    None | Some(Value::Null) => &empty,
                    Some(Value::Object(a)) => a,
                    Some(_) => return Err((INVALID_PARAMS, "Invalid params: `arguments` must be an object".into(), None)),
                };
                if !self.tools.definitions().iter().any(|t| t["name"] == name) {
                    return Err((INVALID_PARAMS, format!("Unknown tool: {name}"), None));
                }
                let result = call_result(self.tools.call(name, args));
                Ok(self.finish(&era, result, false))
            }
            _ => Err((METHOD_NOT_FOUND, format!("Method not found: {method}"), None)),
        }
    }
}

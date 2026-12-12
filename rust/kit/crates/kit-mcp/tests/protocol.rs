//! JSON-RPC / MCP conformance of `kit_mcp::Server` (both eras, errors, stdio framing) against a
//! tiny echo `ToolSet`. Ported from ember-rs `crates/ember-mcp/tests/protocol.rs` (which drove the
//! Ember binary over its meeting tools).

use std::cell::Cell;
use std::io::Cursor;

use kit_mcp::tools::{object_schema, page_props, read_only_annotations};
use kit_mcp::{Args, Server, ServerInfo, ToolError, ToolOutput, ToolResult, ToolSet};
use serde_json::{Map, Value, json};

const TOOLS: [&str; 3] = ["echo", "echo_json", "fail"];
const INSTRUCTIONS: &str = "Echo test server: echo repeats `text`, echo_json pages it, fail always fails.";

/// Test tools; `calls` counts how often `call` actually ran.
#[derive(Default)]
struct Echo {
    calls: Cell<usize>,
}

impl ToolSet for Echo {
    fn instructions(&self) -> String {
        INSTRUCTIONS.into()
    }

    fn definitions(&self) -> Vec<Value> {
        let text = json!({"text": {"type": "string"}, "repeat": {"type": "integer", "minimum": 1}});
        let mut paged = page_props();
        paged["text"] = json!({"type": "string"});
        vec![
            json!({"name": "echo", "title": "Echo", "description": "Repeats `text`.", "inputSchema": object_schema(text, &["text"]), "annotations": read_only_annotations()}),
            json!({"name": "echo_json", "title": "Echo JSON", "description": "Words of `text`, paged.", "inputSchema": object_schema(paged, &["text"]), "annotations": read_only_annotations()}),
            json!({"name": "fail", "title": "Fail", "description": "Always fails.", "inputSchema": object_schema(json!({}), &[]), "annotations": read_only_annotations()}),
        ]
    }

    fn call(&self, name: &str, args: &Map<String, Value>) -> ToolResult {
        self.calls.set(self.calls.get() + 1);
        let a = Args::new(args);
        match name {
            "echo" => {
                a.check(&["text", "repeat"])?;
                let text = a.required_str("text")?;
                let n = a.uint("repeat")?.unwrap_or(1) as usize;
                Ok(ToolOutput::text(vec![text; n].join(" ")))
            }
            "echo_json" => {
                a.check(&["text", "limit", "offset"])?;
                let words: Vec<&str> = a.required_str("text")?.split_whitespace().collect();
                let (limit, offset) = (a.limit(2, 10)?, a.offset()?);
                let page: Vec<&str> = words.iter().skip(offset).take(limit).copied().collect();
                let mut v = json!({"total": words.len(), "words": page});
                if offset + limit < words.len() {
                    v["next_offset"] = json!(offset + limit);
                }
                Ok(ToolOutput::json(v))
            }
            "fail" => Err(ToolError::new("this tool always fails")),
            _ => unreachable!("server rejects unlisted tools"),
        }
    }
}

fn server() -> Server<Echo> {
    Server::new(ServerInfo::new("kit-test", "Kit test tools", "9.9.9"), Echo::default())
}

/// Drives a server through its line API, round-tripping every message as text.
struct Client {
    server: Server<Echo>,
    next_id: i64,
}

impl Client {
    fn new() -> Client {
        Client { server: server(), next_id: 1 }
    }

    /// Sends one raw line; returns the response, if any.
    fn send_line(&mut self, line: &str) -> Option<Value> {
        let r = self.server.handle_line(line)?;
        let text = r.to_string();
        assert!(!text.contains('\n'), "one response = one line");
        Some(serde_json::from_str(&text).unwrap())
    }

    fn raw(&mut self, line: &str) -> Value {
        self.send_line(line).expect("a response")
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let r = self.raw(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string());
        assert_eq!(r["id"], json!(id), "response id");
        assert_eq!(r["jsonrpc"], "2.0");
        r
    }

    fn notify(&mut self, method: &str) {
        assert!(self.send_line(&json!({"jsonrpc": "2.0", "method": method}).to_string()).is_none(), "notifications get no response");
    }

    fn initialize(&mut self) -> Value {
        let r = self.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "kit-mcp-tests", "version": "1"}}),
        );
        self.notify("notifications/initialized");
        r
    }

    /// `tools/call` → result object (asserts it is not a JSON-RPC error).
    fn call(&mut self, tool: &str, args: Value) -> Value {
        let r = self.request("tools/call", json!({"name": tool, "arguments": args}));
        assert!(r.get("error").is_none(), "unexpected JSON-RPC error: {r}");
        r["result"].clone()
    }

    fn calls(&self) -> usize {
        self.server.tools().calls.get()
    }
}

fn meta() -> Value {
    json!({"io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientInfo": {"name": "t", "version": "1"}})
}

#[test]
fn legacy_handshake_lists_tools() {
    let mut c = Client::new();
    let init = c.initialize();
    let r = &init["result"];
    assert_eq!(r["protocolVersion"], "2025-06-18");
    assert_eq!(r["serverInfo"], json!({"name": "kit-test", "title": "Kit test tools", "version": "9.9.9"}));
    assert_eq!(r["capabilities"]["tools"], json!({"listChanged": false}));
    assert_eq!(r["instructions"], INSTRUCTIONS);
    assert!(r.get("resultType").is_none(), "legacy results carry no 2026 fields");
    assert_eq!(c.request("ping", json!({}))["result"], json!({}));
    let list = c.request("tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, TOOLS);
    for t in tools {
        assert_eq!(t["inputSchema"]["type"], "object");
        assert_eq!(t["inputSchema"]["additionalProperties"], false);
        assert_eq!(t["annotations"]["readOnlyHint"], true);
        assert_eq!(t["annotations"]["openWorldHint"], false);
        assert!(!t["description"].as_str().unwrap().is_empty());
    }
    assert!(list["result"].get("ttlMs").is_none());
    let call = c.call("echo", json!({"text": "hi", "repeat": 2}));
    assert_eq!(call, json!({"content": [{"type": "text", "text": "hi hi"}], "isError": false}), "legacy: plain result");
}

#[test]
fn initialize_negotiates_supported_legacy_version() {
    let mut c = Client::new();
    let r = c.request("initialize", json!({"protocolVersion": "2099-01-01", "capabilities": {}, "clientInfo": {"name": "x", "version": "1"}}));
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
    for v in ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"] {
        let mut c = Client::new();
        let r = c.request("initialize", json!({"protocolVersion": v, "capabilities": {}, "clientInfo": {"name": "x", "version": "1"}}));
        assert_eq!(r["result"]["protocolVersion"], v);
    }
    // Missing version → latest legacy.
    let r = Client::new().request("initialize", json!({}));
    assert_eq!(r["result"]["protocolVersion"], "2025-11-25");
}

#[test]
fn modern_stateless_requests() {
    let mut c = Client::new();
    // No initialize: every request is self-describing.
    let d = c.request("server/discover", json!({"_meta": meta()}));
    let r = &d["result"];
    assert_eq!(r["resultType"], "complete");
    assert_eq!(r["supportedVersions"], json!(["2026-07-28", "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]));
    assert!(r["capabilities"]["tools"].is_object());
    assert_eq!(r["instructions"], INSTRUCTIONS);
    assert_eq!(r["_meta"]["io.modelcontextprotocol/serverInfo"]["name"], "kit-test");
    assert_eq!(r["_meta"]["io.modelcontextprotocol/serverInfo"]["version"], "9.9.9");
    assert_eq!(r["ttlMs"], 3_600_000);
    assert_eq!(r["cacheScope"], "private");

    let l = c.request("tools/list", json!({"_meta": meta()}));
    assert_eq!(l["result"]["resultType"], "complete");
    assert_eq!(l["result"]["cacheScope"], "private");
    assert_eq!(l["result"]["tools"].as_array().unwrap().len(), TOOLS.len());

    let call = c.request("tools/call", json!({"_meta": meta(), "name": "echo_json", "arguments": {"text": "a b c", "limit": 2}}));
    let r = &call["result"];
    assert_eq!(r["resultType"], "complete");
    assert_eq!(r["isError"], false);
    assert!(r.get("ttlMs").is_none(), "tool results are not cacheable");
    assert_eq!(r["_meta"]["io.modelcontextprotocol/serverInfo"]["title"], "Kit test tools");
    let payload = json!({"total": 3, "words": ["a", "b"], "next_offset": 2});
    assert_eq!(r["structuredContent"], payload);
    assert_eq!(serde_json::from_str::<Value>(r["content"][0]["text"].as_str().unwrap()).unwrap(), payload);

    // Without `_meta` and without initialize: served as modern-latest (hand-typed probes).
    assert_eq!(c.request("tools/list", json!({}))["result"]["resultType"], "complete");

    let bad = c.request("tools/list", json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "1900-01-01"}}));
    assert_eq!(bad["error"]["code"], -32022);
    assert_eq!(bad["error"]["data"]["requested"], "1900-01-01");
    assert!(bad["error"]["data"]["supported"].as_array().unwrap().contains(&json!("2026-07-28")));
    // A legacy version in `_meta` is not a modern request either.
    let legacy_meta = c.request("tools/list", json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2025-06-18"}}));
    assert_eq!(legacy_meta["error"]["code"], -32022);
}

#[test]
fn modern_meta_after_legacy_initialize() {
    let mut c = Client::new();
    c.initialize();
    assert!(c.request("tools/list", json!({}))["result"].get("resultType").is_none());
    assert_eq!(c.request("tools/list", json!({"_meta": meta()}))["result"]["resultType"], "complete");
}

#[test]
fn json_rpc_errors() {
    let mut c = Client::new();
    c.initialize();

    let r = c.raw("{not json");
    assert_eq!(r["error"]["code"], -32700);
    assert_eq!(r["id"], Value::Null);
    let r = c.raw(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#);
    assert_eq!(r["error"]["code"], -32600);
    let r = c.raw(r#"{"id":7,"method":"ping"}"#);
    assert_eq!((r["error"]["code"].clone(), r["id"].clone()), (json!(-32600), json!(7)));
    let r = c.raw(r#"{"jsonrpc":"2.0","id":7}"#);
    assert_eq!(r["error"]["code"], -32600, "missing method");
    let r = c.raw(r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#);
    assert_eq!((r["error"]["code"].clone(), r["id"].clone()), (json!(-32600), Value::Null));
    let r = c.raw(r#"{"jsonrpc":"2.0","id":"s-1","method":"ping"}"#);
    assert_eq!((r["result"].clone(), r["id"].clone()), (json!({}), json!("s-1")), "string ids work");
    let r = c.raw(r#"{"jsonrpc":"2.0","id":8,"method":"tools/list","params":[1]}"#);
    assert_eq!(r["error"]["code"], -32602);

    assert_eq!(c.request("resources/list", json!({}))["error"]["code"], -32601);
    assert_eq!(c.request("prompts/list", json!({}))["error"]["code"], -32601);
    assert_eq!(c.request("nope/nope", json!({}))["error"]["code"], -32601);
    assert_eq!(c.request("tools/call", json!({"name": "drop_tables", "arguments": {}}))["error"]["code"], -32602);
    assert_eq!(c.request("tools/call", json!({"arguments": {}}))["error"]["code"], -32602);
    assert_eq!(c.request("tools/call", json!({"name": "echo", "arguments": "x"}))["error"]["code"], -32602);
    assert_eq!(c.calls(), 0, "protocol errors never reach the tool set");

    // Argument problems are tool-execution errors the model can read and fix.
    for (tool, args, needle) in [
        ("echo", json!({}), "`text` is required"),
        ("echo", json!({"text": 5}), "`text` must be a string"),
        ("echo", json!({"text": "x", "repeat": -3}), "non-negative integer"),
        ("echo", json!({"text": "x", "color": "red"}), "unknown argument `color`"),
        ("echo_json", json!({"text": "x", "offset": "ten"}), "`offset`"),
        ("fail", json!({}), "always fails"),
    ] {
        let r = c.call(tool, args.clone());
        assert_eq!(r["isError"], true, "{tool} {args}");
        assert!(r.get("structuredContent").is_none());
        let t = r["content"][0]["text"].as_str().unwrap();
        assert!(t.contains(needle), "{tool} {args}: {t}");
    }
    // `arguments` may be omitted or null.
    assert_eq!(c.call("fail", Value::Null)["isError"], true);
    // Client responses and notifications are ignored; the stream stays in sync.
    assert!(c.send_line(r#"{"jsonrpc":"2.0","id":99,"result":{}}"#).is_none());
    assert!(c.send_line(r#"{"jsonrpc":"2.0","id":98,"error":{"code":1,"message":"x"}}"#).is_none());
    assert!(c.send_line(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":3}}"#).is_none());
    assert_eq!(c.request("ping", json!({}))["result"], json!({}));
}

#[test]
fn stdio_framing() {
    let input = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "",
        "   ",
        r#"  {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"echo","arguments":{"text":"multi\nline"}}}  "#,
        "{not json",
        r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#,
    ]
    .join("\n")
        + "\n";
    let mut out = Vec::new();
    server().run(Cursor::new(input), &mut out).expect("clean exit on EOF");
    let out = String::from_utf8(out).unwrap();
    assert!(out.ends_with('\n'));
    let lines: Vec<Value> = out.lines().map(|l| serde_json::from_str(l).expect("stdout line is JSON")).collect();
    assert_eq!(lines.len(), 4, "one line per request; none for notifications / blank lines: {out}");
    assert_eq!(lines[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(lines[1]["result"]["content"][0]["text"], "multi\nline");
    assert_eq!(lines[2]["error"]["code"], -32700);
    assert_eq!(lines[3]["id"], 3);

    // Last line without a trailing newline is still served; empty input is a clean no-op.
    let mut out = Vec::new();
    server().run(Cursor::new(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#), &mut out).unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.ends_with('\n') && out.lines().count() == 1, "{out}");
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), json!({"jsonrpc": "2.0", "id": 1, "result": {}}));
    let mut out = Vec::new();
    server().run(Cursor::new(""), &mut out).unwrap();
    assert!(out.is_empty());
}

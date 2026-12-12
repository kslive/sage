# kit-mcp — MCP server framework (stdio + in-process)

Library only (no binary). Two front ends over the same `ToolSet`:
- `Server` — MCP over **stdio**, newline-delimited JSON-RPC 2.0, synchronous (one request at a time,
  in order), for an app's thin binary (`<App>.app/Contents/MacOS/<app>-mcp`; Ember).
- `Dispatcher` — the same JSON-RPC shapes **in-process**, no transport (Sage's internal tool layer:
  the app's own agent runtime is the MCP client). Depends on `kit-platform` (identity, main bundle
  id) and `serde_json`.

## Thin binary
```rust
static PROD: AppIdentity = …; static DEV: AppIdentity = …;
fn main() {
    kit_platform::identity::install(kit_mcp::bundle_identity(&[&PROD, &DEV], &DEV));
    let info = kit_mcp::ServerInfo::new("sage", "Sage notes", env!("CARGO_PKG_VERSION"));
    let mut server = kit_mcp::Server::new(info, MyTools::new(/* app state, access switch, … */));
    if let Err(e) = server.serve_stdio() { eprintln!("sage-mcp: {e}"); std::process::exit(1) }
}
```

## In-process
```rust
let d = kit_mcp::Dispatcher::new(kit_mcp::ServerInfo::new("sage", "Sage vault", "2.0.0"), tools);
let resp = d.handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));   // Option<Value>
let result = d.call_value("read", &json!({"path": "a.md"}))?;                   // CallToolResult, fast path
```

## API
- `trait ToolSet { fn instructions(&self) -> String; fn definitions(&self) -> Vec<Value>;
  fn call(&self, name: &str, args: &Map<String, Value>) -> ToolResult }`
  - `definitions()` = `tools/list` entries in a fixed order; `call` runs only for a listed name
    (otherwise `-32602 Unknown tool`, `call` never runs). App policy (e.g. an agent-access switch)
    lives inside `call`: return `Err` and the model sees it.
- `ToolOutput { text, structured: Option<Value>, is_error: bool, meta: Option<Value> }` —
  `ToolOutput::text(s)`, `ToolOutput::json(v)` (compact text block + identical `structuredContent`),
  `ToolOutput::with_structured(text, v)`, `ToolOutput::error(text, Option<v>)` (`isError: true`
  with structured data, e.g. candidates), `.with_meta(v)` (result `_meta`, host-app data; the
  modern era adds `…/serverInfo` next to it). `ToolError(String)` (`ToolError::new`) → result with
  `isError: true`. `ToolResult = Result<ToolOutput, ToolError>`. `call_result(ToolResult) -> Value`
  = the MCP `CallToolResult` (shared by `Server` and `Dispatcher`).
- `Dispatcher<T: ToolSet>`: `new(ServerInfo, T)` (reads `definitions()` once — build a new one when
  the catalog changes), `tools()`, `definitions() -> &[Value]`, `handle(&Value) -> Option<Value>`
  (`initialize` answered statelessly, `server/discover`, `ping`, `tools/list`, `tools/call`; a
  request with `_meta[…/protocolVersion]` gets modern decorations, without it plain results; same
  JSON-RPC errors as `Server`; notifications → `None`), `call_value(name, &Value) ->
  Result<Value, RpcError>` (fast path; unknown tool / non-object arguments → `-32602`).
  `RpcError { code, message, data }` (`Display`, `Error`).
- `Args<'a>(&Map)` — `check(allowed)` (unknown argument → error naming allowed keys),
  `str(k)` (trimmed; blank/null → None), `required_str(k)`, `uint(k)` (accepts integral floats and
  numeric strings), `limit(default, max)` (clamped `1..=max`), `offset()`.
- Schema helpers (`kit_mcp::tools`): `object_schema(props, required)` (`additionalProperties:
  false`), `page_props()` (`limit`/`offset`), `read_only_annotations()`.
- `Server<T: ToolSet>`: `new(ServerInfo, T)`, `tools()`, `serve_stdio()` (broken pipe = normal
  exit), `run(BufRead, Write)` (until EOF), `handle_line(&str) -> Option<Value>`.
- `ServerInfo { name, title, version }` — `serverInfo` / `_meta[…/serverInfo]`.
- `bundle_identity(candidates, fallback)` — the candidate `AppIdentity` whose `bundle_id` equals the
  enclosing bundle's id, else `fallback`; `pick_identity(Option<&str>, candidates, fallback)` is the
  pure form.
- `server::{MODERN_VERSIONS, LEGACY_VERSIONS, all_versions(), META_VERSION, META_SERVER_INFO,
  LIST_TTL_MS, error_response(), PARSE_ERROR, INVALID_REQUEST, METHOD_NOT_FOUND, INVALID_PARAMS,
  UNSUPPORTED_PROTOCOL_VERSION}`.

## Protocol (dual-era)
- Modern `2026-07-28`: stateless; `_meta["io.modelcontextprotocol/protocolVersion"]` per request,
  `server/discover`, results carry `resultType: "complete"` and `_meta[…/serverInfo]`;
  `tools/list` / `server/discover` carry `ttlMs: 3600000`, `cacheScope: "private"`. Unknown version →
  `-32022` with `data.supported` / `data.requested`.
- Legacy `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05`: `initialize` (unknown version →
  `2025-11-25`), `notifications/initialized`, `ping`. Requests without `_meta` version before
  `initialize` are served as modern (handy for hand-typed probes).
- Errors: `-32700` parse, `-32600` invalid request (non-object/batch, bad `jsonrpc`, missing method,
  bad id), `-32601` unknown method (no resources/prompts/logging), `-32602` unknown tool / bad
  `params` / non-object `arguments`. Bad argument *values* → tool result `isError: true` (model can
  retry). Client responses and notifications get no reply.

## Tests
`cargo test -p kit-mcp`: unit (arg helpers, schema helpers, identity pick, dispatcher: plain/modern
shapes, tool `_meta` kept next to serverInfo, JSON-RPC errors, fast path) and `tests/protocol.rs`
(both eras, version negotiation, JSON-RPC errors, tool errors as results, stdio framing) against an
in-test echo `ToolSet`.

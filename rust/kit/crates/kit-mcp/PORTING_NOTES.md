# kit-mcp porting notes

Ported from ember-rs `crates/ember-mcp` (Ember 2.0). The protocol layer (`server.rs`) is 1:1 with
Ember: same versions, era rules, error codes/messages, `ttlMs`/`cacheScope`, line framing.

## kit changes vs ember-mcp
Parametrized:
- `serverInfo` (`"ember"` / `"Ember meetings"` / crate version) → `ServerInfo` passed to `Server::new`.
- `INSTRUCTIONS` const and `tools::definitions()/call()` → `ToolSet` trait (`instructions`,
  `definitions`, `call`); `Server<T: ToolSet>` replaces `Server { db: Db, access }`.
- `identity()` (Ember prod/dev flavor by enclosing bundle id) → `bundle_identity(candidates,
  fallback)` / `pick_identity` over caller-supplied `AppIdentity`s (uses
  `kit_platform::workspace::main_bundle_id`, so no direct objc2 dependency).

Made public (were private helpers in `tools.rs`): `Args` (`check`, `str`, `uint`, `limit`, `offset`,
new `required_str`), `ToolOutput` (+ `text()`), `ToolError` (+ `Display`/`Error`), `object_schema`,
`read_only_annotations` (was `READ_ONLY`), `page_props` (was the inline `page` object),
`error_response` (was `error`), `all_versions`, `META_*`, `LIST_TTL_MS`. Added `Server::serve_stdio`
(the stdin/stdout + broken-pipe handling that lived in Ember's `main.rs`).

Dropped (Ember-only; stay in ember-mcp):
- `[[bin]] ember-mcp` / `main.rs` (CLI `--db`, usage text) — apps own thin binaries.
- Meeting tools (`list_meetings`, `search_meetings`, `get_meeting`, `get_transcript`,
  `meeting_stats`), `Args::range`/`speaker`, `db.rs` (read-only SQLite over Ember's DB), `time.rs`
  (local date parsing/formatting for meetings), `default_db_path`, `prefs_domain`,
  `access_enabled` (`ember.agentAccess`), `AccessCheck` + `ACCESS_OFF` (an app's access switch now
  lives inside its `ToolSet::call`). Deps `rusqlite`, `libc`, `objc2-foundation`, `ember-core`,
  `ember-store` removed.
- Tests: `tests/readonly.rs` (Ember DB lock-freedom) and the DB-backed parts of `tests/protocol.rs`
  (fixture/real-DB tool behaviour, access switch); `db.rs`/`time.rs`/`tools.rs` unit tests. The
  protocol conformance tests were ported in-process against an echo `ToolSet` (no binary to spawn);
  `stdio_framing` covers what spawning the binary checked (one line per response, EOF exit).

Behaviour note: `tools/call` still validates the name against `definitions()` before `call`, so a
`ToolSet` with a dynamic catalog gets its definitions built once per call (as Ember did).

## Additions after P0 (SageTools, W05)
- `Dispatcher` (new, no Ember counterpart): the `Server`'s JSON-RPC shapes in-process for an app whose
  own agent runtime is the MCP client. Stateless (no `initialize` state; a request with the modern
  `_meta` version gets the modern decorations, otherwise plain results). Unlike `Server`, the catalog
  is read once at construction, so unknown-tool checks do not rebuild `definitions()` per call.
- `ToolOutput.is_error` / `ToolOutput.meta`: `isError` results with `structuredContent` (e.g. the
  candidates of an ambiguous path) and result `_meta` for host data (UI labels, change records). The
  modern era inserts `…/serverInfo` into an existing `_meta` instead of replacing it. Ember's tools
  never set either, so its wire output is unchanged.

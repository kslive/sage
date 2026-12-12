# sage-tools — Sage's internal MCP tool layer

The only implementation of vault operations for agents (spec 02 R1, `ARCHITECTURE.md` §6.5). Every
engine (local Qwen3.5/GigaChat/Qwen3, cloud DeepSeek/GLM), `sage-eval` and tests go through it. Served
in-process with MCP tool schemas and JSON-RPC-shaped calls; no stdio, no network, no external clients.
Blocking (file I/O): call off the main thread.

## Per turn
```rust
let binding = TurnBinding::new(vault.clone(), index.clone(), now)      // root cwd, vault scope, Permissions::Test
    .with_scope(Scope::Folder(rel("Work/W/Meetings")));               // cwd = folder (Note scope: cwd = its folder + current note)
// + pub fields: journal, permissions (InApp{writes}), turn, session, language, sidebar_sort, selection, cancel
let server = InternalServer::new(ToolRegistry::standard(), binding);
let defs: Vec<Value> = server.definitions(&ToolFilter::intents(&[Intent::Navigate, Intent::Read])); // MCP tools/list entries
let block: String = server.workspace_block(SMALL_BUDGET);              // <workspace>…</workspace>
let chip = server.running_chip(&call);                                 // step card while running
let reply: CallReply = server.call(&ToolCall::new(id, "list", json!({"path": "Meetings"})));
// reply.result = MCP CallToolResult {content:[{type:"text",text}], structuredContent, isError, _meta}
// reply.outcome = ToolOutcome (typed), reply.cached = repeated identical call in this turn
if let ToolOutcome::NeedsConfirmation(op) = &reply.outcome { /* confirm card */ server.apply_confirmed(op); }
let d = server.dispatcher();   // kit_mcp::Dispatcher: handle(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call",…}))
```
Providers map the MCP definitions to their native format: `render::openai(specs)` /
`render::openai_from_mcp(def)` (DeepSeek/GLM `tools`), `render::template_tools(specs)` (chat-template
`tools` with one-line descriptions for local models), `render::mcp(specs)`.

## Types (crate root)
- `ToolRegistry` (`Copy`): `standard()`, `specs(&ToolFilter) -> Vec<&'static ToolSpec>`, `spec(name)`,
  `validate(&ToolCall) -> Result<ValidCall, ToolError>` (schema check + coercion, never panics),
  `execute(ValidCall, &ToolCtx) -> ToolOutcome`, `apply_confirmed(PendingOp, &ToolCtx) -> ToolOutcome`
  (refused with `StaleEtag` when an affected note changed since the proposal), `running_chip(&ToolCall, AppLanguage)`.
- `ToolSpec { name, class: ToolClass{Read,Write,Destructive}, summary, description, params (JSON Schema),
  path_params (existing paths), new_path_params (created/destination names), intents: &[Intent] }`.
- `Intent { Navigate, Read, Search, Date, Write, Organize, Delete, Meta, History }`;
  `ToolFilter { classes, intents, names }` + `all()`, `read_only()`, `intents(&[..])`, `names(&[..])`.
- `ToolCall { id, name, args }` (`ToolCall::new`); `ValidCall` (`id()`, `name()`, `args()`).
- `ToolCtx<'a>` (borrowed; `TurnBinding::ctx()`): vault, index, journal, cwd, current_note, selection,
  scope, permissions, turn, session, now, language, sidebar_sort, cancel.
- `Permissions { InApp { writes }, Eval, Test }`, `Scope { Vault, Folder(RelPath), Note(RelPath) }`,
  `Selection { note, text, lines }`, `SortOrder { Name, Modified }`, `TurnId` (`TurnId::new()` UUID),
  `ChangeId` (`<turn>/<n>`).
- `ToolOutcome { Done { model_text, data, chip, change, truncated, next_offset } | NeedsConfirmation(PendingOp) | Failed(ToolError) }`.
- `PendingOp { id, call, reason: ConfirmReason{Delete,Bulk,FolderMove,FolderRename,Overwrite}, paths, to,
  notes_inside, etags, summary, chip }`.
- `ChangeRecord { id, op: ChangeOp, path, from, also, diff: Option<DiffPreview{lines,added,removed,total_lines,truncated}>, call_id, turn, journaled }`.
- `Chip { kind: ChipKind, icon, text, summary, target, hidden }`: `text` = present-tense running label
  (`Key::ChatStepListing/Reading/Searching/…`, «Смотрю Work/W/Meetings…»), `summary` = done count
  (`Key::ChatStep{Notes,Folders,Lines,SearchResults,TagsCount,LinksCount,PropertiesCount,CommitsCount}` via
  `plural_in`, + `ChatStepShowingRange` when paged; `+A −R` for writes). The past-tense done label
  (`Key::ChatStepListed/Read/…`) is built by the UI from the tool name + args + `structuredContent`.
- `ToolError { NotFound{path,suggestions}, Ambiguous{query,candidates}, OutsideVault, ReadOnlyPath,
  NotMarkdown, Exists, StaleEtag{current}, AnchorNotFound{old}, AnchorNotUnique{old,count},
  InvalidArgs{message,schema_hint}, TooLarge{limit}, WritesDisabled, Io, Cancelled }` — `Display` is the
  English model-facing text (what happened + what to do); `to_json()` = `structuredContent`
  (`{error, detail, message}`).
- `Journal`: `open(dir, Vault) -> io::Result<Journal>` (`<AS>/<dir>/journal`), `undo_change(&ChangeId)`,
  `undo_turn(&TurnId) -> Result<Vec<RelPath>, UndoError>`, `changes(&TurnId)`, `prune(keep_days)`;
  `UndoError { NotFound, ModifiedSince{path}, Conflict{path}, AlreadyUndone, Io }`.
- `resolve(ctx, raw, Want{Note,Folder,Any})`, `resolve_note`, `resolve_folder`, `resolve_new(ctx, raw, note, create_parents) -> NewPath{path,parent,missing}`,
  `check_writable_note`, `check_writable_folder`.
- `workspace_block(&ToolCtx, budget_tokens)` (header says «note changes by AI: OFF» when `Permissions::InApp { writes:
  false }`, so the model can tell the user why), `estimate_tokens`, `SMALL_BUDGET` (1 500), `CLOUD_BUDGET` (6 000),
  `BULK_LIMIT` (5), `specs::*` page limits, `schema_hint(&ToolSpec)`, `diff_preview(before, after)`.

## Tools (names final)
| Tool | Class | Args |
|---|---|---|
| `get_context` | read | — |
| `list` | read | `path?` (default cwd; `.` cwd, `/` root), `depth?`, `recursive?`, `sort?` name/modified, `kind?` all/folders/notes, `offset?`, `limit?` (50, ≤ 200) |
| `tree` | read | `path?`, `max_depth?` (2, ≤ 6), `limit?` lines (150, ≤ 400) |
| `read` | read | `path`, `offset_line?` (1) or unique `line_prefix?`, `limit_lines?` (200, ≤ 500). Up to 16k chars per page. Returns `total_lines`, `truncated`, `next_offset_line`, `etag` and `frontmatter` |
| `search` | read | `query`, `path?` (default: folder scope, else vault), `mode?` fts/regex/title, `tags?`, `date_from?`, `date_to?`, `offset?`, `limit?` (10, ≤ 50) |
| `find_by_date` | read | `date?` (YYYY-MM-DD, DD.MM.YYYY, YYYY-MM, «вчера», «за ноябрь», "last 7 days", …) or `from?`/`to?`, `path?`, `limit?` |
| `links` / `tags` / `notes_with_tag` / `frontmatter` | read | `path` / `path?`,`limit?` / `tag`,`path?`,`offset?`,`limit?` / `path` |
| `git_log` / `git_diff` / `git_show` | read | `path?`,`limit?` / `path`,`rev?` / `path`,`rev` |
| `create_note` | write | `path`, `content?`, `frontmatter?`, `unique?`, `create_parents?` |
| `edit` | write | `path`, `edits: [{old,new}]` (each `old` unique; identical repeated pairs applied once; anchors also match across no-break/thin spaces and curly vs straight quotes, still uniquely, only the matched range changes) or `replace_all` + `content` + `expected_etag` (confirmed); `expected_etag?` |
| `append` | write | `path`, `content`, `under_heading?` |
| `set_frontmatter` / `add_tag` / `remove_tag` | write | `path`, `patch` (null deletes) / `path`, `tag` |
| `create_folder` | write | `path`, `create_parents?` |
| `move` | write | `path` or `paths`, `to_folder`, `create_parents?`, `update_links?` — folders / > 5 items confirmed |
| `rename` | write | `path`, `new_name`, `update_links?` — folders confirmed |
| `delete` | destructive | `paths` (or `path`) — always confirmed; to the Trash |

Invariants enforced here, not in prompts: R6 resolution (exact → relative to cwd → unique match in the cwd
subtree → unique in the vault; case-insensitive fallback; ambiguity = error with candidates; no root
fallback), sandbox (`..`, `~`, absolute paths outside, symlink escapes → `OutsideVault`; hidden/`assets`
→ `ReadOnlyPath`; only `.md` writable; 2 MB write cap), journal before every write, atomic writes,
stale-etag checks, per-turn repeat cache (reads and failures invalidated by any applied write).

## Confirmation and literal edits

`apply_confirmed` refreshes the vault, pins the paths and move destination from the
displayed operation and checks the recursive note count and recorded note versions.
A newly created alias or a different working directory cannot redirect approval.
A missing or modified note requires another proposal. A cancelled proposal leaves
the vault untouched.

`line_prefix` can locate a unique paragraph outside the first read page. A duplicate
marker reports `AnchorNotUnique`. Supply either the marker or `offset_line`. For
replacements, a model may copy a numbered read result and append unnumbered text.
Line labels from the read response are stripped while the new content is preserved.

## Tests
`cargo test -p sage-tools`: unit (schema, catalog, render, chips, diff, resolution helpers, anchored
edits, append) + `tests/golden.rs` (W09 structural replica, APFS clone in a temp dir; trash = temp dir)
+ `tests/perf.rs` (`--release --test perf -- --nocapture` asserts the budgets).

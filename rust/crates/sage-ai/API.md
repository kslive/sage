# sage-ai — API (agent runtime part; `engine` + `models` are documented by SageEngines below/elsewhere)

Agent runtime for every engine over the internal MCP tool layer (`sage-tools`), chat sessions, inline editor
actions, AITaskRegistry feed. Contracts: `docs/rust-port/ARCHITECTURE.md` §6.9, §6.15; behaviour: specs/02 Part C,
specs/06. Threads: every turn runs on its own worker thread; callbacks fire on that thread (hop to main yourself).

## Wiring (app, W14)
```rust
let cfg = AgentConfig::new(&kit_platform::paths::app_support());          // chats/ + journal/ under <AS>/<dir>
let client = CloudClient::with_endpoints(CloudEndpoints::from_env("SAGE_CLOUD_BASE").unwrap_or_default());
let providers = Arc::new(EngineProviders::new(Arc::new(engine_store.clone()), client)
    .with_local_host(model_host));                                         // feature `local`
let agent = Agent::new(cfg, ToolRegistry::standard(), providers);          // opens chats/index.json (off main)
```
Features: `local` = `LocalProvider` over kit-llm `ModelHost` (the app enables it). Cloud is always compiled.

## Agent
| Call | Notes |
|---|---|
| `send(session, UserInput{text, attachments}, WorkspaceState, on) -> TurnHandle` | emits `Thinking` synchronously (≤ 5 ms), appends the user message, runs the turn; a running turn of that chat is cancelled |
| `regenerate(session, Option<AiEngine>, ws, on)` | drops answers after the last user message, answers again (optionally with another engine) |
| `edit_and_resend(session, msg, text, ws, on)` | drops `msg` and later, sends `text` with the original attachments |
| `changes_after(session, msg) -> Vec<TurnId>` / `undo_turns(&vault, &turns)` | «Отменить изменения прошлого ответа?» before regenerate / edit |
| `undo_change(&vault, session, msg, &ChangeId)` / `accept_change(..)` / `undo_answer(&vault, session, msg)` | change-card «Отменить» / «Принять», footer «Отменить все изменения ответа»; part states updated |
| `insert_into_note(session, msg, NoteInsert::{Append(path), NewNote{folder}}, &ws) -> Result<ChangeRecord, String>` | «➕ В заметку» / `/заметка` through `append` / `create_note` (journaled; adds a Change part) |
| `inline(InlineAction, InlineDoc, on) -> TurnHandle` | ⌘J actions on the selected engine, no tools; `.answer` modes (Ask, Summary): empty → `EmptyAnswer` |
| `compact(session, ws, on)` | «/сжать» |
| `context_usage(session, &ws) -> ContextUsage{used, limit}` | context ring |
| `run_turn_blocking(session, input, ws, approve, on) -> TurnOutcome` | headless (eval): auto-answers confirmations |
| `sessions() -> &SessionStore`, `journal(&vault) -> Option<Journal>`, `tools()`, `config()` | |
| `subscribe_tasks(Arc<dyn Fn(&TaskEvent)>) -> Subscription` | `TaskEvent::{Started{key, label, route}, Finished, Failed, Cancelled}` with `sage_core::tasks::AITaskKey` |
| `cancel_running(session)` | chat deleted / vault switched |

`TurnHandle`: `cancel()`, `confirm(&id, approve)`, `answer_locally()` (only after a cloud error; reruns the same
message on `ProviderSource::local()`, the answer records `instead_of`), `answer_id()` (preallocated id of the answer),
`user_id()`, `wait() -> TurnOutcome{session, message, error}`, `wait_timeout(d)`, `is_finished()`.

`WorkspaceState { vault, index, cwd, current_note, selection, scope, language, sidebar_sort, now: Option<…> /*None = wall
clock*/, writes_enabled, git_commit }` — bound into the per-turn `sage_tools::mcp::InternalServer`.
`cwd` stays relative to the open folder even when `scope` is `Vault`. Whole-vault
search and the base directory for a relative reference are independent.

`AgentConfig` (defaults): `max_tool_calls` 16, `turn_wall_time` 180 s (confirmation waits excluded), `temperature` 0.7
(`sage.ai.temp`), `step_temperature` 0.3, `step_top_p` 0.9, `max_tokens` 4096, workspace budgets 1500 (small) / 6000
(cloud) tokens, `compact_at` 0.8, `keep_after_compaction` 0.4, `seed`.

## Routing and attribution

The internal MCP server owns file operations for every provider. For engines marked
`caps.small_model` a turn without attachments can finish from a validated tool result
alone. `grounded` formats factual listings, explicit lookups, pagination and receipts.
`command` parses bounded literal instructions, `literal` handles the numbered paragraph
form and `transfer` handles a single exact transfer. Summaries and open questions still
go through the provider. A zero-generation answer is labelled “Sage · Vault” in the UI.
Use `stats.steps` in the trace to distinguish model calls from a tool-only turn.

`route::conversation` recognises short references to an open note, a current
location or a named folder. It only handles a whole question. For example,
«о чём тут» reads the active note through MCP before generating the answer.
Complete reads use a single answer with tool calls disabled. A separate
instruction for the summary stays out of the tool result and saved history.
An empty note needs no generation. A partial read allows more pages.
A request for an unqualified folder goes through standard path resolution,
including the ambiguity response for two matching folders.

A protected explicit destination is checked before invoking a provider. Resolving a
relative path or a copied link must preserve its scope and literal percent characters.
Confirmation applies to the listed targets only. Declining a confirmation ends the
turn and prevents any remaining tool calls from the same response from running.

## Events and parts
`AgentEvent::{Thinking, ReasoningDelta, TextDelta /*sanitized*/, ToolStarted{call_id, tool, chip, args, prerun},
ToolFinished{call_id, chip, change, error, result, cached}, ConfirmRequired{id, op}, ConfirmResolved{id, approved},
Compacted{compacted, text}, Done{engine, turn, changes, stats, commit}, Error(AgentError)}`.
`MessageFolder::new(msg).apply(&ev) -> Option<MessageDelta{id, generation, changed_parts}>` folds them into
`Part::{Reasoning, Step, Text, Change{change /*diff in change.diff*/, state}, Confirm, Error, Summary}` — the runtime
persists answers with the same folder. `AgentError` kinds (`kind()` = persisted id; UI text = W11's `Chat*` keys): no_model,
model_not_downloaded, load_failed, out_of_memory, needs_key, cloud_auth, cloud_quota, cloud_rate_limited,
cloud_unreachable, cloud_timeout, cloud_server, cloud_context_too_long, cloud_content_filter, cloud_request (detail = API
message), budget, cancelled, empty_answer, internal; `actions()` → error-card buttons. Cloud mapping
(`provider::cloud::{map_error, abort_error}`, test `cloud_mock::cloud_error_mapping_table`): offline / DNS / refused /
connection lost → unreachable; connect / first-token / idle deadline → timeout; 401/403, GLM 1000–1005 → auth; 402, GLM
1113/1308–1321 (also on 429) → quota; 429, GLM 1302/1305 → rate_limited; 5xx, unclassified error chunk mid-stream,
malformed stream, abort `network_error`/`insufficient_system_resource` → server; context hints / GLM 1261 / abort
`model_context_window_exceeded` → context_too_long; GLM `sensitive` / DeepSeek `content_filter` → content_filter;
other 4xx → request. One request per turn, never a silent local answer.

## Providers
`trait Provider { engine(), caps(), stream(req, &cancel, on) }`, `ProviderEvent::{Text, Reasoning, ToolCallStarted,
ToolCall, Malformed}`. `trait ProviderSource { current(), local(), for_engine(e) }`; `EngineProviders` (app),
`StaticProviders::{new, with_local, set_current, set_local}` (tests/eval).
`CloudChatProvider::new(CloudClient, CloudCredential, model, think_longer)`; `LocalProvider::new(ModelHost, &ModelSpec, dir)`
(feature `local`). `FakeProvider::{from_script, load(path), cloud(steps), local(steps), from_fn(engine, caps, f),
with_delay, with_caps, requests(), call_count()}`.

### Recorded scripts (`rust/tests/fixtures/provider-scripts/`, synthetic text)
| Script | Exercises |
|---|---|
| folder-listing.json | reasoning row → `list` step card → streamed markdown answer with links |
| long-answer-stream.json | streamed table + 3 code blocks (streaming vs final render parity) |
| edit-note.json | `read` → `edit` → change card with diff + «Отменить» |
| delete-confirm.json | `delete` → confirm card (approve / cancel) → answer |
| cloud-timeout.json | partial text then `CloudTimeout(GLM)` → error card with «Ответить локально» |
| protocol-leak.json | `<think>` + DSML in text → nothing raw visible |
| small-talk.json | local engine label, plain answer |

## Sessions (`SessionStore`, ARCHITECTURE §8.2)
`open(dir)`, `list(vault)`, `meta(id)`, `load(id)`, `load_arc(id)`, `create(vault, ChatContext)`, `insert(Session)`,
`rename`, `set_pinned`, `set_context`, `delete`, `append(id, Message)`, `upsert(id, Message)`, `update_message(id, msg, f)`,
`truncate_after(id, msg)` (keeps msg), `truncate_from(id, msg)`, `search(vault, q, &cancel) -> Vec<SessionHit>`,
`subscribe(f) -> Subscription` (`StoreEvent::{Changed, Removed, Imported}`), `flush()`,
`import_v1(chats_json) -> Result<ImportReport{total, imported, skipped}, StoreError>` (M6; read-only; idempotent;
undecodable → `Err(Undecodable)`, backup copy `chats/chats.v1-undecodable.json`, index written so the guard is set).
Files: `chats/index.json` + `chats/<UUID>.json` (`"v": 2`, ISO-8601, uppercase UUIDs); writes coalesced on a writer
thread, temp + rename; undecodable session files are never overwritten.

## Other modules
`sanitize::{Sanitizer (streaming), sanitize, has_protocol_markup}`, `route::{intents, prerun, followup}` (small-model
pre-routing: folder listings incl. «какие подпапки у X» / "show me the X folder" / vault root, «quoted» note names,
day ranges «с 8 по 10 декабря» / "from December 8 to December 10" → `find_by_date{from,to}` or search
`date_from/date_to`, «когда менялась заметка X.md» → `git_log`, «какие заметки ссылаются на эту» → `links`;
`followup` = «а во второй?» → `list` of the n-th folder of the previous answer, from folder links or plain `📁 path/` lines),
`history::{build, build_from, full_tokens, compaction_split, summary_input}`, `prompt` (system prompts, few-shot, inline
prompts, `list_answer_hint`), `tokens::estimate*`.

Small local models (caps `small_model`), tuned on SageEval's local matrix: the per-turn `<workspace>` block is sent with
the current user message (system, tools, few-shot and history stay a stable prefix; cloud keeps it in the system
prompt); a routed folder listing shows every entry of a folder with ≤ 15 entries, else a page of 10, followed by
`prompt::list_answer_hint` (counts + answer shape, model-only text, not persisted in `wire`); an edit of the open note
(«в этой заметке замени …») pre-runs `read` of it; a repeated identical call (served from the server's repeat cache)
forces the final answer at once (cloud: on the second repeat). Every engine: visible text goes through a streaming
link repair (`linkfix`) — a markdown link target that names nothing but folds (spaces, `%20`, case, NFC, brackets,
dashes) to exactly one vault path is rewritten to it; anything else is left as written. The answer language follows
the user's message (`prompt::reply_language`: script of the message without paths / note names / quoted names; UI
language only when undecided) — system prompt, hints and the workspace `language:` line. «да»/"yes" right after a
declined or pending confirmation re-proposes that operation (prerun, confirmed again) on every engine; small-model
routing also pre-runs `delete` for explicit targets («удали заметку X.md»), single days («что было 13.10.2026?»),
backlinks («какие заметки ссылаются на эту?») and reads of the open note for questions about it.

## Tests
`cargo test -p sage-ai` — unit (sanitizer fuzz, routing, history, prompts, errors) + `tests/agent_loop.rs` (loop over
the real tool layer with FakeProvider) + `tests/sessions.rs` (import fixtures generated by
`gen/chats_v1/gen.sh` with 1.1.0's Swift Codable models; perf budgets) + `tests/cloud_mock.rs` (DeepSeek/GLM over the
kit-cloud mock server).

## engine / models (owner SageEngines, W10)
```rust
// sage_ai::models
pub mod catalog { all(); spec(id); by_repo(repo); sections(); DEFAULT_ID = "qwen3.5-4b"; SWIFT_DEFAULT_ID = "qwen3-4b-2507"; }
pub struct ModelSpec { id, name, repo, revision /*pinned commit*/, size_bytes /*exact*/, ram_gb, group: ModelGroup, arch: Arch, context_tokens, files: &[ModelFile], desc_key }
ModelsService::new(ModelsConfig::new(root)) // stat-only scan (43 µs); state()/installed()/model_dir()/spec() are cache reads (~250 ns, main-thread safe)
  .download(id) .cancel(id) .delete(id) -> Result<(), ModelError::{Downloading, UnknownModel}> .refresh() .is_downloading(id)
  .subscribe(Arc<dyn Fn(&str, &ModelState)>) // ModelState::{NotInstalled, Downloading{done,total}, Verifying, Installed, Failed(String)}
// sage_ai::engine
pub enum AiEngine { Local, DeepSeek, Glm }  // id() "local"|"deepseek"|"glm" = `sage.ai.engine`; display_name() «На Mac»/«DeepSeek»/«GLM»
EngineStore::new(EngineConfig { defaults, secrets: sage_core::secrets::Secrets, client: CloudClient, models })
  .snapshot() -> EngineSnapshot { selected, selected_implicitly, effective: Effective::{Ready(EngineRef)|NeedsKey(p)|NeedsDownload(id)|None}, local, deepseek, glm, think_longer }
  .select(e) .set_local_model(id) .set_cloud_model(p, id) .set_think_longer(on) .refresh_models(p) .subscribe(f) .models()
  .set_key(p, key, cancel) -> Result<KeyInfo { region, models, model }, ClientError> // blocking: validate (GLM region) → store key+model → select p
  .remove_key(p)                                                   // forgets the provider's model (+ GLM region), keeps the selection
EngineSnapshot: .label() «DeepSeek · deepseek-flash» · .chip_parts() · .cloud(p) · .is_ready(e) · .think_longer_available() (cloud with a key)
CloudEngineState { provider, has_key, key_hint /*«sk-••••••••3f2a»*/, model /*None = auto*/, models, checking, region, list_error }
  .effective_model() .default_model() // auto = kit_cloud::pick_model(models, None, prefer_fast: true)
selected_engine(stored, deepseek_key, deepseek_model) -> (AiEngine, implicit) // the resolution rule, pure
impl EngineResolver for EngineStore { resolve(cancel) -> Result<ResolvedEngine, AgentError>; resolve_local() } // ResolvedEngine::{Local{spec,dir}, Cloud{cred,model,think_longer}}
cloud_model_subtitle(&CloudEngineState, id) -> String // «Быстрая · по умолчанию» / «Умнее, но медленнее»
```
Threads: `snapshot`/`select`/`set_*`/`remove_key`/`refresh_models` are cheap and fine on main (`snapshot` 32 µs debug);
`set_key` and `resolve` block on the network → workers. Subscribers run on the thread that caused the change (settings
writes, model workers, listing threads): UIs hop to main themselves (`sage_app::ui::engine_switcher` coalesces to one
`invalidate()`). The store emits only when the snapshot changed; per-model download ticks come from `ModelsService`.
Rules: absent `sage.ai.engine` = 1.1.0 (DeepSeek iff key + `sage.deepseek.model`), never written by reads; a selected cloud
without a key is `NeedsKey`, never another engine; the switch is read at turn start, so it applies to the NEXT request.
Downloads: listing at the pinned commit must equal the manifest before any transfer; progress = complete files + in-flight
bytes, monotonic, exact total; `Verifying` while kit hashes a finished file; cancel keeps finished files (resume skips
them); delete refused while a job exists; 1.x Qwen3 folders count as installed with `config.json` + weights and are never
deleted by the service on its own. Model descriptions are localization keys (`desc_key`, approved mockup copy).
UI on top (sage-app `ui::engine_switcher`): segmented, model chip + menu, sidebar footer, Settings › ИИ cards, `llm_row`.
Tests: `tests/models_service.rs` (HF mock: progress, cancel/resume, listing mismatch, delete refusal, 1.x Qwen3 8B DWQ
untouched; `--ignored`: live listings, one real download), `tests/engine_store.rs` (resolution, keys via kit-cloud mock).

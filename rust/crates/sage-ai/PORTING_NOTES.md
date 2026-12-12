# sage-ai — porting notes (agent runtime, sessions)

Swift sources: `Projects/App/Sources/RealAICoordinator.swift` (RAC), `Projects/ChatFeature/Sources/ChatViewModel.swift`
(CVM), `Projects/ChatService/Sources/ChatStore.swift`, `Projects/CoreKit/Sources/Domain/{ChatModels,AITool}.swift`.
1.1.0 diagnosis: specs/02 Part B. Every item below is a deliberate 2.0 change from specs/02 Part C / decisions.

## Kept from 1.1.0
- Inline editor prompts (RAC:98-137) verbatim minus zh; `prefix(6000)`; `.answer` modes (ask, summary) treat an empty
  result as an error (EditorViewModel.swift:292-334).
- Chat title = first user message, ≤ 60 chars (CVM:412-414); sessions without `vaultPath` are not listed (CVM:74-77).
- Compaction instruction text (CVM:189-191); a 1.x `📌 …` message imports as a `Summary` part.
- AITaskRegistry keys/route (`sage_core::tasks`): started on send, finished on answer, failed on error, cancel on stop.
- Deletion only after explicit confirmation, into the Trash (now via the tool layer's confirm flow).

## Replaced (specs/02 Part C)
- Flattened `prior.prefix(1000)` history (RAC:179-186, B2-12) → real multi-turn messages incl. the persisted tool
  exchange of each answer (`Message.wire`), bounded by a token budget that keeps the most recent turns.
- Free-text JSON tool protocol + lenient parser (AIT) → native tools through the internal MCP server, per engine.
- Full-tree prompt (`treeText.prefix(2500)`, B2-5) → `workspace_block` from sage-tools each turn.
- 12 steps, buffered output, silent empty answers (B2-14/16) → ≤ 16 calls + wall time, streaming, forced final
  answer, typed `EmptyAnswer`/`Budget` errors; sanitizer for any protocol leak (B2-15).
- Cloud-first per step with silent local fallback, cancel → local (B2-3/4) → the selected engine only; cloud
  errors end the turn with a typed error + «Ответить локально» (`TurnHandle::answer_locally`).
- 24-message compaction (CVM:182-199) → token-based at 80 % of the engine context; marker `Part::Summary`.
- `chats.json` rewritten on every save → one file per chat + index, writer thread, temp + rename; `chats.json`
  imported once and never written.
- Small-talk shortcut without history (RAC:73-86, «?» → same greeting) → removed; every message is a normal turn.

## Local answers and evaluation

- An exact folder listing or literal command can return the structured MCP result
  directly. This avoids a second interpretation of note names, counts and paths.
  Ambiguous edits must resolve their target before anything is written.
- History imports and streamed responses both pass through protocol cleanup. Legacy
  files remain intact. Links carry the original vault path with Markdown and URL escaping.
- The end-to-end evaluation includes tool-only turns. For the split by model activity,
  count turns with nonzero `stats.steps` in the run traces. Provider-script tests and
  local HTTP fixtures exercise tool definitions, streaming, errors and retries.

## Decisions taken in this slice (tell the orchestrator if any needs owner input)
- `Part::Change` carries the diff inside `change.diff` (sage-tools `ChangeRecord`), no separate `diff` field.
- `AgentError` gained `NeedsKey(provider)` and `EmptyAnswer`; `AgentEvent` gained `ConfirmResolved`, `Compacted`,
  and `tool/args/prerun` (ToolStarted), `result/cached` (ToolFinished), `turn/commit` (Done); `ProviderEvent` gained
  `Malformed`.
- `Agent::new(cfg, tools, Arc<dyn ProviderSource>)` instead of `(cfg, tools, EngineStore, ModelsService)`: the
  engine store implements `EngineResolver`; `EngineProviders` turns it into providers (tests/eval inject
  `StaticProviders`).
- Few-shot examples use `Examples/…` paths and «(example)» prefixes so they cannot be confused with the vault.
- Answer-locally replaces the failed answer unless that answer already changed notes (then both stay).
- Undecodable `chats.json`: backup copy `chats/chats.v1-undecodable.json`, original untouched, guard written.
- Git: one `Sage · AI · <labels>` commit per answer that changed notes, only the changed paths (old + new for moves).

## engine / models (SageEngines, W10)
Swift sources: `CoreKit/Sources/Domain/ModelSpecs.swift` (catalog), `ModelService/Sources/{ModelService,ModelStorage}.swift`
(downloads, install detection), `CoreKit/Sources/Domain/SettingsStore.swift:106` (`cloudAIActive`), `SettingsFeature`
(DeepSeek key save/delete). Ember 2.0: `ember-app/src/ui/settings/cloud.rs`, `ember-core/src/models.rs`.

Kept from 1.1.0:
- The six Qwen3 models keep their ids and repos (`ModelSpecs.swift:106-137`) → a 1.x download is never re-downloaded;
  a 1.x snapshot counts as installed with `config.json` + a weights file (`ModelStorage` rule); nothing deletes it on its own.
- Engine resolution when `sage.ai.engine` is absent: DeepSeek iff a key exists AND `sage.deepseek.model` is non-empty,
  else local; reading never writes the key (M4: nothing migrated).
- Removing the DeepSeek key clears `sage.deepseek.model` (`deleteDeepseekKey`); 1.x secret accounts unchanged.

Replaced / deliberate changes (specs/02 R21–R23, decisions 5–7):
- One global engine «На Mac | DeepSeek | GLM» (`sage.ai.engine`) instead of «DeepSeek on/off»; GLM added with region
  auto-detect (Z.ai, then BigModel China) and its own model choice.
- Saving a key selects that provider (Ember 2.0 behaviour; 1.1.0 needed a separate toggle).
- Auto DeepSeek model = the fast non-thinking pick (`kit_cloud::pick_model(.., prefer_fast: true)`) instead of 1.1.0's
  «first id containing chat».
- A selected cloud engine without a key is `NeedsKey` — never a silent fallback to the local model (1.1.0 fell back on any
  error); «Ответить локально» is the explicit `resolve_local()`.
- «Думать дольше» (`sage.ai.thinkLonger`) — cloud only, off by default.
- 2.0 lineup Qwen3.5 2B/4B (default)/9B + GigaChat 3.1 Lightning; every entry pinned to a Hub commit with an exact file
  manifest (sizes + SHA-256): honest progress (complete files + bytes in flight, monotonic, exact total), the pinned
  listing is compared with the manifest before any transfer, `Verifying` while files are hashed. 1.1.0 showed the
  progress of the current file only and did not pin revisions.
- Cancel keeps finished files (resume skips them); delete is refused while a job runs.
- Settings UI (sage-app `ui::engine_switcher`): engine tiles + model rows + key blocks per the approved settings mockup B;
  model deletion asks inline in the row (1.1.0: an alert) — the AI cards are built outside Settings' own state, so the
  speech tab's dialog is not reachable from them.

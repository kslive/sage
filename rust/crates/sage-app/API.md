# sage-app API

Sections are per module owner (ARCHITECTURE.md §3.2).

## `updater` (SageUpdater, W19)

kit-updater with Sage's 1.x identity; ARCHITECTURE.md §6.13 (the kit split the contract's `UpdaterConfig` into
`UpdaterConfig` + `UpdaterTimings` + `SystemHost`; the Sage values below are the contract's).

```rust
pub const USER_AGENT: &str = "Sage-Updater";
pub const FEED_ENV: &str = "SAGE_UPDATE_FEED";          // feed override; the dev flavor runs the updater only with it
pub const VERSION_FALLBACK: &str = "1.0.0";
pub const NOTIFIED_KEY: &str = "sage.update.notified";  // never written (notifications off)
pub fn keys() -> kit_updater::UpdaterKeys;               // sage.update.auto / .lastcheck / .pending.version / .pending.path,
                                                         // last_announced = sage.whatsnew.version, onboarded = sage.onboarded
pub fn config(identity, flavor, feed_override: Option<String>) -> Option<UpdaterConfig>; // None = updater off
pub fn timings() -> UpdaterTimings;                      // UpdaterTimings::sage_1x(): 6 h throttle, 24 h poll, throttled launch check
pub fn host() -> kit_updater::SystemHost;                // version fallback + localize
pub fn localize(key: &str) -> String;                    // update.err.* → Key::SettingsUpdateErr* (1.x mapping)
pub fn start(sink: EventSink) -> Option<UpdaterService>; // installed identity/flavor
pub fn apply_pending_on_quit();                          // applicationWillTerminate, after the editor flush
pub fn toast_for(phase: &UpdaterPhase) -> Option<UpdateToast>; // RootView.handleUpdatePhase
pub struct UpdateToast { icon, text, success, action_label, route: ToastRoute /*RestartUpdate | OpenUpdates*/ }
```

Shell wiring (1.x behaviour): `start` once the main shell is first shown (after onboarding — 1.x ran its check from
the shell's `.task`); `did_become_active` from `NSApplicationDidBecomeActive`; Settings › Updates calls
`check_in_background` on appear and offers `check_now` / `update` / `restart` / `set_auto_update`; phase events →
`toast_for` (no system notifications); `UpdaterEvent::WhatsNew` (2.0.x release notes) → What's New card
(`sage_core::release_notes::announcement`). Swap engine: `.new/.bak` with rollback, destination = the resolved running
bundle guarded by bundle id (a dev build can never write `/Applications/Sage.app`).

## `migrations` (SageUpdater, W19)

```rust
pub struct Context<'a> {
    pub settings: SettingsOn<'a>, pub app_support: PathBuf /*<AS>/<dir_name>*/, pub current_version: String,
    pub bundle_path: String /*resolved running bundle*/, pub sessions: &'a SessionStore /*<AS>/chats*/,
    pub start_speech_download: &'a mut dyn FnMut(&'static str) /*SpeechService::download*/,
    pub read_secret: &'a dyn Fn(&str) -> bool /*|a| sage_core::secrets::get(a).is_some()*/,
    pub login_item: Option<&'a dyn Fn(bool) -> bool> /*kit_platform::login_item::set_enabled; None in dev / SAGE_QA*/,
}
pub fn run_all(ctx: &mut Context) -> Report;  // M1…M9 in order; blocking I/O → call on a worker before any UI reads state
pub struct Report { m1: M1Report, m2_chinese_mapped: Option<bool>, m3: sage_speech::migration::M3Report,
    m5_llm_model: String, m6: M6Outcome, m7_secrets: Vec<(String, bool)>, m8: M8Outcome, m9: WhatsNewPlan }
```

| # | Effect | Guard |
|---|---|---|
| M1 | `pending.version == current` → pending keys cleared; pending whose staged app vanished → cleared; `.bak/.new` self-heal next to the running `.app` | always |
| M2 | `sage.language = zh` → `en` | `sage.chineseRemoved` |
| M3 | `sage_speech::migration::run_m3_with` | `sage.speech.whisperRemoved` |
| M4 | nothing written (`sage.ai.engine` only on a user switch) | — |
| M5 | nothing written (`SettingsOn::llm_model`: stored id, else 1.x default for onboarded users) | — |
| M6 | `SessionStore::import_v1(<AS>/chats.json)`; `Undecodable` → `sage.chats.importNotice` = true; the shell shows one toast at start (`toast.chatsImportFailed`) and clears it (file kept, backup in `chats/`) | `<AS>/chats/index.json` |
| M7 | DeepSeek key, per-vault git token, legacy git token read once (kit-secrets converts legacy keychain items, prod) | per account |
| M8 | login item registered once unless `sage.gen.launch == false` | `sage.gen.launchDefaulted` |
| M9 | `UpdateLogic::whats_new_plan`: fresh → version recorded; 1.x → `Showcase` (shell shows the 2.0 What's New, writes `sage.whatsnew.version` on dismiss); 2.0.x → `FetchNotes` (updater service) | `sage.whatsnew.version` |

## Release tooling (SageUpdater, W19)

- `scripts/release-check.sh --version X.Y.Z --body notes.md --asset Sage-X.Y.Z.zip --asset Sage-X.Y.Z.zip.sha256
  [--release-json f] [--helper-release-json f] [--no-swift] [--json report]`; `--self-test`.
- `scripts/rehearse-ota.sh --zip Sage-X.Y.Z.zip [--body f] [--sha256 f] [--from 1.0.x,1.1.0] [--mode quit,restart]
  [--scenario ok|sidecar|trap|prerelease|all] [--keep] [--launch]`; `--self-test`.
- `tools/swift-updater-1x/build.sh --out <dir> [--ref v1.1.0]` → the real 1.x updater as a CLI (`decode`, `sha`,
  `compare`, `rehearse`); logic shared by both scripts in `scripts/ota_rules.py`.

## `ui::voice` (SageVoice, W16)
- `VoiceController::new(speech: SpeechService, on_action: Rc<dyn Fn(VoiceAction)>)` — one per chat composer (main thread, cheap clone).
  `available()` (mic shown; follows downloads/deletes/selection live), `phase()`, `shows_overlay()` (hide the composer),
  `toggle(&composer_text)` (mic), `confirm()` (✓/Return: transcribe + `VoiceAction::Send`), `cancel()` (×/Esc/new chat/context switch:
  `VoiceAction::SetInput(prefix)`, no final pass). Session events hop to main and coalesce to one render per run-loop turn.
- `voice_overlay(&VoiceController) -> View` — 1.1.0 orb overlay + live text; place over header+messages+composer (parent:
  `.transition(opacity)` + `easeOut 0.12`). Owns Esc / Return shortcuts. `voice_overlay_body(&palette, &OverlayState, motion, now, on_cancel, on_confirm)` for previews.
- `mic_button(&VoiceController, input: impl Fn() -> String) -> View` (EmptyView when unavailable); `mic_button_body(&palette, active, on_tap)`.
- `model_row_data(&SpeechRow, lang) -> SpeechRowView` — localized row data (desc / «Apple Silicon only», progress «X / Y МБ», error text).
- Test: `tests/voice_ui.rs` (`harness = false`, offscreen TestWindow, fake recognizer + fixture audio).

## `ui::onboarding`, `ui::whats_new` (SageFirstRun, W18)
- `onboarding_view(OnboardingDeps, on_finish: Rc<dyn Fn(OnboardingOutcome)>) -> View` — concept B «Живое превью», full window
  (draws under the titlebar). `OnboardingDeps { engines: EngineStore, speech: SpeechService, defaults: &'static Defaults
  /*prefs::standard()*/, motion: bool /*!reduce_motion()*/, pick_folder: Rc<dyn Fn() -> Option<PathBuf>> /*pick_folder_panel*/,
  physical_memory: u64 /*physical_memory()*/ }`. Before `on_finish` it writes `sage.vault.{path,bookmark}`, `sage.model.llm`
  (always explicit), `sage.speech.model`, the cloud model pick, `sage.ai.engine` (when not already the explicit choice),
  `sage.language`, `sage.whatsnew.version = APP_VERSION`, then `sage.onboarded = true`. `on_finish` fires after the hand-off
  (`HANDOFF` = 0.75 s; at once under Reduce Motion): swap the root to the main shell without a transition.
  `OnboardingOutcome { vault, first_prompt: Option<String> }` — a clicked «Попробуйте спросить» question (open the chat, ask it).
- `pick_folder_panel()`, `physical_memory()`, `left_width(w)`, `preview_frame(window) -> (scale, origin)`, `PV` (660×500).
- `onboarding::flow` (pure state machine: `Step`, `Flow::{nav, plan_for, summary, next_to_start}`, `KeyCheck`, `ItemState`,
  `DlSummary` — honest bytes, speed, ETA), `onboarding::folder::FolderInfo::{scan, from_snapshot, greeting, question, step,
  answer}` (the picked folder's real tree + the scripted «ПРИМЕР»), `onboarding::art` (mockup icons, option row, note, chip,
  buttons, `size_text/of_text/speed_text/eta_text` in the UI language), `speech_option(&palette, lang, &SpeechRow, selected,
  on_select)` (voice row; Intel TinyASR dimmed + inert).
- `whats_new_showcase(defaults, WhatsNewFacts { whisper_freed_bytes: Option<u64> /*Report::whisper_freed_bytes()*/,
  had_deepseek_key, engine_label /*EngineStore snapshot().label()*/, engine_local }, motion, on_try_chat, on_close) -> View` —
  concept B «Чат на сцене», full-window modal (M9 `Showcase`). Both callbacks record
  `sage.whatsnew.version` first. Esc and × dismiss. `whats_new::timeline` drives the demo (≈ 3.2 s, once).
- `SettingsHost::replay_whats_new` opens the same showcase from Updates, including in the dev build
  without an updater. `AppModel::replaying_showcase` is separate from pending announcements.
  Replays omit migration-only facts and preserve the stored version. The performance tiles and
  onboarding generation rates use the sample in `docs/rust-port/PERFORMANCE.md`.
- `release_notes_card(version, notes_markdown /*release_notes::announcement(body, lang)*/, on_close) -> View` — 2.0.x card
  (1.1.0 `WhatsNewOverlay`); `on_close` → `UpdaterService::dismiss_whats_new()`.
- Test: `tests/first_run.rs` (`harness = false`; flows on a scratch suite + temp vault + local HF mock + kit-cloud mock,
  min-window fit en/ru, transition timing, `FIRST_RUN_STRIPS=<dir>` writes the animation strips).

## Shell: `model`, `lifecycle`, `menu`, `deeplink`, `services`, `wiring`, `ui::{shell, sidebar, titlebar, toasts, tray}` (SageShell, W14)

- `model::AppModel` (Rc, main thread; `AppModel::new(Services, ModelOptions)` + `start()`): the router
  (`router.{view, selected, sidebar_open, search_open, settings_tab, chat_context, chat_opened}` — kit-ui `State`s),
  `go(AppView)`, `open_note(&RelPath)`, `open_chat(ChatContext)`, `ask_vault(&str)`, `open_settings(SettingsTab)`,
  `open_search()/close_search()`, `toggle_sidebar()`, `invoke_inline_ai()`, `reveal_in_sidebar(&RelPath)`,
  `select(Option<RelPath>)` (editor open + recents + inline task read + tree cursor), `highlighted()`, `location()`,
  `set_selection_text`. Toasts: `toasts` (`ToastCenter`: one at a time, 2.8 s), `toast_success/error`, `toast_action()`.
  AI tasks: `tasks: State<AITaskRegistry>`, `on_task_event(TaskEvent)` (agent subscription; «Sage replied · Open» toast
  unless the user looks at the target), `node_phase`, `open_node_task`, `open_task_route`, `ask_about(&RelPath)` (row ✦).
  Vault: `binding()` → `services::VaultBinding{vault, index}`, `tree: State<Arc<TreeSnapshot>>`, `vault_root`,
  `bind_vault`, `set_vault`, `change_vault()` (folder picker hook), `sync_tree()`; file ops on workers: `create_note/
  create_folder(Option<RelPath>)` (0.8 s double-fire guard, inline rename), `rename(&p, name)` / `move_item(&p, &dir)`
  (PLAN §11: the open note stays open at its new path — `sync_tree` keeps paths inside an in-flight move until
  `paths_moved(&[(from, to)])` re-points recents, expanded folders, selection, cursor, multi-selection, the chat
  context, the visible chat's scope (`ChatPort::paths_moved`) and stored chats; `is_moving`, `has_moves_in_flight`;
  agent moves/renames take the same path: `agent_move_began()` (every path counts as present until it lands — the
  vault's tree event arrives first) + `agent_move_finished(&[(from, to)])`; renames by other apps close the note, 1.1.0),
  `request_delete` → `pending_delete` + `confirm_delete/cancel_delete`, `delete_now(paths)` (multi-selection, no
  prompt — 1.1.0), `delete_selected()` (⌘⌫). `model::{moved_path, moved_context}` (pure re-pointing).
  Sidebar tree: `sidebar.{expanded, sort, renaming, multi, cursor, focused, width, scroll_request}`, `flat()` (cached
  `model::tree::Flat`), `tap_row(&p, Modifiers)`, `move_cursor(down, shift)`, `return_key()`, `delete_from_tree()`,
  `toggle_folder/expand/ensure_visible`, `row_selected`. Git: `git_policy()`, `refresh_git_binding()`,
  `restart_git_timer()`, `on_local_edit()` (2.5 s debounce, 5 s cooldown), `run_auto_sync()`, `sync_git(done)` (save guard:
  editor flush → `git_sync_began` → sync on a worker → tree refresh → `git_sync_ended` → toast). Lifecycle:
  `did_become_active()` (+ `show_pending_notices()`: the one-time M6 toast), `prepare_quit(done) -> bool` (`applicationShouldTerminate`: editor `flush_all` pulls the JS
  tail, then `done`), `flush_all()`, `start_updater()`, `on_updater_event`, `whats_new`, `dismiss_whats_new()`,
  `open_external(file, Option<root>)` (deep links); a language change calls the editor's `refresh_strings`.
  Ports to screens: `install_editor(Rc<dyn EditorPort>)` (`set_visible(view == Editor)` on every view change),
  `install_chat(Rc<dyn ChatPort>)` (+ live-QA probes:
  `EditorPort::{is_ready, loaded, text, insert_text}`, `ChatPort::{send_text, turn() -> ChatTurn{running, last_tool,
  error, messages}, paths_moved}`), `screens: RefCell<Screens>` (settings / search / onboarding (built on first show) /
  What's New / engine footer / titlebar editor controls; the voice overlay is the chat panel's), `hooks` (delete alert,
  folder picker, menu rebuild, window appearance, activation). `ModelId::hop(f)` runs `f(&model)` on main from any thread.
- `model::tree`: `flatten(snapshot, expanded, sort) -> Vec<FlatRow>` (visits expanded folders only), `ordered_children`,
  `ancestors_to_expand`, `row_key`, `row_indent`. `model::git_sync::Policy` (+ `ON_CHANGE_DEBOUNCE`, `COOLDOWN`).
- `services::{Services, ServicePaths, VaultBinding, cloud_client, unload_local_on_switch}`: `Services::system(paths,
  speech)` builds models → EngineStore → EngineProviders (+ the app's resident `kit_llm::ModelHost`,
  `Services::model_host`; sage-ai feature `local`) → Agent (call off main after the migrations).
  `unload_local_on_switch(engines, host) -> Subscription` (held by the model): switching the global engine away from
  «На Mac» unloads the model on a worker at once (idle-timeout unload unchanged); switching back loads on the next use.
- `wiring::install_screens(model, report) -> Wired{editor, chat}`: editor host, chat panel (per vault), search palette,
  Settings (`ai_cards` = `engine_settings_section`), sidebar `engine_footer` (one `EngineUi`; every `EngineLink` →
  Settings › ИИ), onboarding, What's New. AI changes to the open note → editor `on_external_change` (chat
  `notes_changed` hook); agent moves/renames → `agent_move_began/finished` (chat `agent_moves` hook, hopped in order).
  Test: `tests/shell_wiring.rs` (`harness = false`, real screens offscreen).
- `qa::SageQa::{new, exec_verb, start_verb, wait_until, state_line}` — Sage's live-QA verbs (list in `qa.rs`).
- `lifecycle::run() -> !` (fonts, secrets, migrations + services on a worker, model, single main window, menu, tray,
  deep links, quit = editor flush → `updater::apply_pending_on_quit`), `lifecycle::app()`, `install_menu`.
- `menu::main_menu(model, app_name, show_main)` + `SHORTCUTS` (⌘, ⌘F ⌘⌫ ⌘S ⇧⌘T ⌘1/2/3 ⌘J ⌘L; no ⌘N).
- `deeplink::{parse(url, scheme), resolve(link, vault_root) -> Option<Action>}` (`sage://open` prod, `sage-rs://open` dev).
- `ui::shell::{root_view, handle_key}`, `ui::sidebar::{sidebar, row_menu, drag_payload, vault_item_object,
  parse_vault_item}`, `ui::titlebar::{titlebar, crumb_segments, collapsed_crumbs}`, `ui::toasts::toasts_layer`,
  `ui::tray::{Tray, tray_view, perform, TrayAction}`.

## `ui::chat::{transcript, blocks, trace, cards, code}` (SageChatView, W11)

Concept B «Ход работы» transcript (specs/06 §3–§5, §9–§12). Main thread only.

For a growing paragraph, `Text::markdown_streaming` prepares the unfinished inline
run. `fade_appended_text` reveals the appended UTF-16 ranges for 120 ms with the
old glyphs and caret visible. Reduce Motion skips the mask. `streaming_frames`
checks the old glyphs in live frames. The final document uses the regular parser.
When the turn ends, the folded step and elapsed-time captions replace their
predecessors immediately, then fade from 64% opacity. `trace_frames` checks
29 live samples for leftover letters and blank captions, and verifies that the
disclosure stays in place during expansion and collapse.

| Item | Contract |
|---|---|
| `transcript::MessageList` | Held by `ChatPanelModel` as `Rc<RefCell<_>>`. `replace_all(Vec<Message>)` (open/switch, jumps to the bottom), `upsert(Message, Option<&MessageDelta>)` (append or replace by id; text parts re-parse incrementally), `truncate_from(id)` / `truncate_after(id)`, `set_running(Option<MessageId>)` (streaming answer: «Думаю…» row, open trace; `None` folds the trace, animated), `get`, `messages`, `len`, `last_user`, `last_answer`, `toggle(id, UiToggle)`, `trace_folded(id)`, `scroll_to_bottom(animated)`, `is_following`, `has_new_content`, `built_rows` (virtualization probe), `clear_view_cache()` (palette/language change). Every mutation invalidates. |
| `transcript::transcript_view(list, TranscriptConfig) -> View` | Fills its frame; column ≤ 720 centred; `ScrollView` + `LazyVStack` (`ForEach::lazy`), autoscroll while at the bottom, «↓ Новое» pill otherwise; empty state when the list is empty. Links: `.on_open_link` → `on_open(OpenTarget::Href, ⌘)`, accent `.link_color`, path tooltip. |
| `TranscriptConfig` | `{ actions: Rc<ChatActions>, engine: AiEngine /*askBody*/, engine_label /*running header fallback*/, scope: ScopeKind, git_on, local_ready /*«Ответить локально»*/ }` |
| `ChatActions` | `Rc<dyn Fn>` callbacks, `Default` = no-ops: `on_confirm, on_undo_change(MessageId, ChangeId), on_accept_change(MessageId, ChangeId), on_undo_turn, on_regenerate(MessageId, Option<AiEngine>), on_edit, on_copy(MessageId, plain) /*notification; the copy itself is done*/, on_insert(MessageId, InsertMode), on_retry, on_answer_locally, on_error_action, on_scope_folder(RelPath), on_open(OpenTarget, reveal), on_pending_click(confirm id) /*ConfirmDock focus hook*/, on_suggestion(String)`. |
| `transcript::message_view(list, id, cfg)` | One message as drawn (tests/bench). |
| `transcript::{copy_to_clipboard, set_clipboard_sink}` | All copies; tests redirect them (never the user's pasteboard). |
| `blocks::{ChatBlock, ParsedDoc, parse, prep_inline, inline_text, block_view}` | 1.1.0 block set + nested/ordered/task lists, wikilinks, autolinks, table alignment, 200-row cap. `ParsedDoc::update(src)` = incremental parse identical to a full parse. |
| `trace::{layout, MessageLayout, TraceNode, NodeStatus, trace_view, Glyph, glyph}` | Parts → trace nodes (past-tense labels, read folding, change/confirm nodes, narration), fold rules (`auto_folded`, `keeps_open`). |
| `cards::{file_change_card, error_card, error_texts, message_header, header_engine_text, answer_actions, regenerate_items, insert_items, summary_strip, user_bubble, typing_row, empty_state}` | Message chrome. |
| `code::{code_block_view, highlighted, highlight_now, find_syntax}` | `syntect` + `two-face` highlighting on one worker thread (`sage-chat-highlight`), incremental per streaming block; results are token classes coloured from the palette. |

## `ui::chat::{panel, header, composer, dock, rail, mentions, slash}` (SageChatPanel, W12)

Chat panel around the transcript (specs/06 §2, §4.4, §6–§9; concept B). Main thread only; no file I/O on main
(session loads, undo, inserts, context usage, mention and rail search run on workers and hop back).

| Item | Contract |
|---|---|
| `panel::ChatPanelModel::new_handle(ChatServices) -> ChatPanelHandle` | `ChatPanelHandle = Rc<RefCell<ChatPanelModel>>`. Subscribes to the session store, `EngineStore` and speech availability; installs the panel key monitor (Esc, ⇧⌘H, ⌘K while `visible`). |
| `panel::chat_panel_view(&ChatPanelHandle) -> View` | Header + rail (push ≥ 900 pt chat width, overlay below) + transcript + `ConfirmDock` + composer / setup card + voice overlay; drop target (`DropType::Object` sidebar rows via `ui::sidebar::parse_vault_item`, `FileUrl` notes inside the vault; others → toast). Call from the shell's root closure every render. |
| `panel::ChatServices` | `{ agent, engines, vault, index, speech: Option<SpeechService>, hooks: ChatHooks }`. |
| `panel::ChatHooks` | `open_note(&RelPath)`, `reveal_in_sidebar(&RelPath)`, `open_settings(tab)`, `show_toast(text, is_error)`, `insert_at_cursor(String) -> bool`, `location() -> (cwd, Option<note>)`, `git_commit() -> bool`, `notes_changed(&[RelPath])` (tool writes / undo / insert), `before_send()` (flush the editor), `agent_moves: Arc<dyn Fn(AgentMove) + Send + Sync>` (called on the agent's worker, in order: `Began` at `ToolStarted` of `move`/`rename` — released while a confirm waits, again at approval — then `Finished(old→new pairs)` (`move_pairs(change, result)`; undo of a change/answer/previous turns = reversed pairs)). `Default` = no-ops. Hooks run with the model borrowed: never call back into the panel synchronously. |
| `ChatPanelModel` fields (ARCH §6.15) | `session, scope, engine, context_usage, messages: Rc<RefCell<MessageList>>, running, composer: ComposerState` + `persisted, title, scope_auto, editing, dock: Option<Dock>, popover: Option<Popover>, rail: RailState, visible`. |
| Shell entry points | `open_for_scope(ChatContext)` (1.x per-context ✦), `ask(query)` (palette «Спросить Sage»: vault scope, new chat, sent at once), `ask_about_selection(note, (from, to), text)` (⌘L / «В чат»: quote pill + focus), `new_chat()`, `toggle_rail()`, `focus_rail_search()`, `location_changed()`, `set_visible(bool)`, `set_vault(vault, index)` (per-vault isolation; running turns stop). |
| Actions | `send()` (slash command → `run_slash`, ✎ → edit & resend), `send_input(UserInput)`, `stop()`, `regenerate(Option<AiEngine>)` and `edit_and_resend(msg, text)` (ask «Отменить изменения прошлого ответа?» in the dock when later turns changed notes), `begin_edit(msg)` / `edit_last()` (↑) / `cancel_edit()`, `confirm(id, approve)`, `escape() -> bool` (model menu → popover → dock (Esc = Отмена) → rename → stop → edit → unfocus), `undo_change / accept_change / undo_turn / insert_into_note / error_action / answer_locally`, `set_scope / clear_scope / open_scope_picker`, `attach / remove_attachment`, `rename_session / begin_rename / commit_rename / toggle_pin / request_delete / resolve_delete`, `set_think_longer`, `toggle_voice`. |
| Streaming | Per turn a `TurnPipe` folds `AgentEvent`s with `sage_ai::MessageFolder` on the agent's worker and hops to main at ≤ 30 Hz (`FLUSH_INTERVAL` 33 ms; confirm / end immediately); the answer id is `TurnHandle::answer_id()` (placeholder shown in the Enter frame). Streams continue when the user switches chats (rail «run» dot); switching back shows the live fold. |
| `composer::{ComposerState, composer_view, setup_card, attachments_from, context_ring, scope_chip, quote_label}` | `ComposerState { value: State<ComposerValue>, attachments, think_longer }`; field = kit `ComposerField` (1–8 lines, `ReturnKey::ShiftNewline`: ↩ sends, ⇧↩/⌥↩ new line — deliberate change vs 1.1.0, PLAN §11), mention tokens = atomic pills (`mentions::token_id`), ≤ 10 mentions/message. |
| `dock::{dock_view, confirm_texts, path_lines, btn}` | Dock above the composer: `Dock::Confirm` (exact paths ≤ 10 + «ещё N»), `Dock::UndoPrevious`, `Dock::DeleteChat`. |
| `header::{header_view, make_engine_ui}` | Rail toggle, title (click = rename), `engine_switcher::{engine_segmented, model_chip}` (SageEngineUI), ⋯ menu (rename, pin, delete) in-tree. |
| `rail::{RailState, rail_view, sections, row_time}` | Pinned / Сегодня / Вчера / Ранее, lazy rows (`ForEach::lazy`), hover pin/rename/delete, search over titles + message text (`SessionStore::search` on a worker), accent bar on the active row; `sage.chat.railOpen`. |
| `mentions::{search, MentionSearcher, MentionResults, mention_popover, mention_pill, pill, popover_card, menu_row}` | @-search over the tree snapshot + index tags (rank: prefix > word start > substring, then recency) on a worker with a generation guard. |
| `slash::{SlashCommand, parse, filter, slash_menu, COMMANDS}` | `/новая /сжать /кратко /найти … /сегодня /вчера /заметка /область /модель` (+ en aliases); unknown `/words` are sent as text. |
| Tests | `cargo test -p sage-app --lib -- ui::chat::` (unit) and `cargo test -p sage-app --test chat_panel [-- <filter>]` (offscreen interaction + perf prints; release for budgets). |

In the full window, `chat_panel_in_shell` accounts for the leading file sidebar.
At 900 pt of available panel width and above, the 240 pt rail pushes the column.
Below that threshold, the rail covers it with a dismissible scrim. Both modes
preserve the mounted transcript and composer. The chat and file panes move via
`DocumentMotion` and `SageMotion::pane`. `rail_live_transition` checks opening,
closing and reversing. `history_and_tree_together` exercises both panes.

## `ui::editor` (SageEditor, W15) — ARCHITECTURE §6.12

One CodeMirror 6 `WKWebView` per window, created once at launch (pre-warm over two run-loop turns, off the
render path) and reused for every note, chat and Settings visit — note switches use the epoch protocol, unmounts only
re-parent the web view (never reloaded). Bundle: `rust/resources/editor` (built from `rust/editor-src`).

- `EditorHost::new(EditorDeps { agent: Option<Agent> }, EditorCallbacks { on_open_note, on_ask_chat(Option<Attachment>),
  on_selection, on_new_note, on_open_folder, on_local_edit })` — call once at launch (behind onboarding/loading).
- Notes / vault: `set_vault(Option<Vault>)`, `set_vault_has_notes(bool)`, `open(Option<RelPath>)` (flush → epoch bump →
  pull the unsent JS tail → worker read → `sageSetDoc`), `current()`, `view() -> View` (keep it mounted under
  chat/Settings).
- Saves: JS debounce 250 ms / max 1 s → Rust 600 ms debounce → `Vault::write_atomic` on the serial `sage-editor-io`
  worker; `flush_save()` (sync, main: switch/rename/delete/git sync/vault change); `flush_all(done)` (quit: pulls the
  JS tail first, `done` after the write or a 1 s guard). `git_sync_began()` / `git_sync_ended()` (deferred save, 60 s
  guard, reconcile). `on_external_change(&RelPath)` = 1.1.0 reconcile (reload only without unsaved edits) — call it for
  `VaultEvent::NoteChangedOnDisk` AND AI changes to the open note.
- Settings: `set_spellcheck(bool)` (`sage.gen.spell`, applied via `sageSetSpellcheck`), `set_theme(&ThemePalette)`,
  `refresh_strings()` (language change), `toggle_outline()` / `outline_open()` / `outline() -> Arc<Outline>`
  (`sage.outline.open`, `sage.outlineWidth` 180–340; headings + words computed on the worker per text generation),
  `outline_toggle_button(&host) -> View` (titlebar).
- AI / chat: `invoke_inline_ai()` (⌘J menu; `Agent::inline`, coalesced ≤ 30 Hz), `ask_in_chat()` (⌘L menu → JS →
  `on_ask_chat(Some(Attachment::Quote { note, lines: (from, to), text }))`; empty paragraph → `None`),
  `insert_ai_result(&str)` (at the caret, undoable in the editor), `focus()`.
- Probes (bench/QA/tests): `is_ready()`, `ready_count()`, `web_instance_id()`, `web_controller()`,
  `last_switch_stats() -> SwitchStats { main_ms, pushed_ms }`, `doc_message_ms_max()`.
- Building blocks: `bridge::{EditorBridge, JsMessage, doc_action, accept_fetched, pending_state, push_js_string,
  decode_image}`, `session::EditorSession` (EditorViewModel save/switch/reconcile/carry-over), `io::{Sched, AppSched,
  NoteStore, FlushOutcome}`, `inline_ai::{InlineAi, decide_submit}`, `link_insert::{LinkInsertModel, build_link}`,
  `image_scheme::{handler, plan, mime_for}` (`sageimg://local/<percent-abs-path>`, vault-only, > 256 KB off main),
  `preview::cases()` (fixed-state views for the visual diff).
- Bridge, JS → Rust: `ready`, `doc {text, epoch, flush?, seq}`, `selection`, `openLink`, `requestAI`, `requestLink`,
  `escape`, `insertImage {b64, ext}`, **`askChat {text, fromLine, toLine}`** (2.0). Rust → JS: 1.1.0 set +
  **`sageSetSpellcheck(bool)`, `sageDocState()`, `sageAskChat()`** (2.0); `sageGetDoc()` now also returns `seq`.
- Tests: `cargo test -p sage-app --lib ui::editor` (81), `cargo test -p sage-app --test editor_offscreen` (10, real
  web view offscreen), `cargo test -p sage-app --release --test editor_switch_bench` (sage_bench «editor_bench»),
  `cd rust/editor-src && npm ci && npm test` (76) / `npm run build`.

## `ui::search` (SageSearch UI, W04) — ⌘F / ⌘K palette on `sage_vault::search::SearchIndex`
- `SearchPalette::new(index: SearchIndex, vault: Vault, open: State<bool> /*router's searchOpen*/, actions: PaletteActions)` — one
  per vault, main thread, cheap clone; `open() / close() / toggle() / is_open()` are thin wrappers over `open`.
- `PaletteActions { open_note: Rc<dyn Fn(RelPath)>, reveal: Rc<dyn Fn(RelPath)> /*expand + select folder in the sidebar*/,
  ask: Rc<dyn Fn(String)> /*trimmed query; "" → open the vault chat*/ }` — the palette closes itself before each.
- `search_overlay(&SearchPalette) -> View` — mount always in the root ZStack; empty while closed; scrim + 600 pt panel 90 pt
  from the top, fade in/out `SageMotion::fade`. Keys inside: ↑/↓ (ask row included), ↩ open/ask, ⌘↩ reveal the selected
  row's folder, Esc close; click: row, folder chip (reveal), ask row, scrim (close).
- Model probes (tests/bench): `query() / set_query() / is_loading() / rows() / selected() / move_selection() / submit() /
  reveal_selected() / activate(&row) / ask()`; `DEBOUNCE` (0.25 s), `MAX_LIST_HEIGHT` (420).
- `rank::{compose, recents, NameCache, PaletteRow, RowKind, name_score}` — pure composition (worker side).
- `panel_body(&ThemePalette, &PanelState { query, loading, rows, selected })` — pinned panel for the visual diff.
- Recents: the shell keeps `sage.search.recents` (`sage_vault::search::recents::{push, remove, rename}`); the palette only reads.
- The first page carries worker-prepared, non-selectable labels. Theme and backing-scale
  changes use ordinary text until matching labels arrive. Pending searches keep the current
  rows in place and reject clicks or keyboard activation of stale targets. The worker keeps
  at most two generations of the first ten rows, reuses only identical text, style, role
  and width, and releases both generations on dismissal.
- Tests: `cargo test -p sage-app --test search_palette` (offscreen), bench:
  `cargo run --release -p sage-app --example palette_bench`; visual diff: `sage-visual-diff run --area search` (refs:
  `tools/swiftui-ref-sage/Sources/SearchCases.swift`).

## `ui::engine_switcher` (SageEngines, W10) — ARCHITECTURE §6.10–6.11, chat mockup B, settings mockup B
- `EngineUi::new(store: EngineStore, on_link: Rc<dyn Fn(EngineLink)>)` — build ONCE per owner (it holds the store
  subscription → coalesced main-thread `invalidate()`); cheap clone. `EngineLink::{ConnectKey(CloudProvider),
  DownloadModel(&'static str), AllModels}` — the shell routes all of them to Settings › ИИ.
- `engine_segmented(&ui) -> View` — chat header «✦ На Mac | DeepSeek | GLM •» (`sage_segmented_body`, accent thumb,
  matchedGeometry smooth 0.2 s). Ready engine: one click → `EngineStore::select` (applies to the next request); not ready
  (no key / model missing): dimmed + dot, click → its `EngineLink`, selection untouched; tooltip lists what is missing.
- `model_chip(&ui, open: Binding<bool>) -> View` — «deepseek-v4-flash ⌄» / «Скачать…» / «Подключить…»; its menu is an
  in-tree overlay (300 pt, trailing-aligned, closes on any click outside or a pick): models of the selected engine (✓,
  «Быстрая · по умолчанию»), «Думать дольше» toggle (cloud with a key only), «GLM: нужен ключ · Подключить…» per engine
  that is not ready, «Настройки ИИ…». Opening lists cloud models once when none are cached. Esc = the caller's
  (`ChatPanelModel::escape` closes `model_menu_open`).
- `engine_footer(&ui, open: Binding<bool>) -> View` — sidebar footer line (dot · model · «облако DeepSeek» / «работает
  локально» / «нужен ключ» · ⇅), click → engine menu above it (three engines, ready ones switch, others link; «Настройки
  ИИ…»). The text fills the line and wraps (≤ 2 lines each) instead of truncating; the menu spans the sidebar between
  8-pt insets (230 pt at 246, 184 at the 200-pt minimum; rows wrap). The shell adds the gear 2 pt after ⇅
  (`sidebar::engine_footer_view`); install as `Screens::engine_footer = Some(Rc::new(move || engine_footer(&ui, open.binding())))`.
- `engine_settings_section(&ui) -> Vec<Vec<CardItem>>` — Settings › ИИ cards for `SettingsDeps::ai_cards`: engine tiles
  (live state, click selects), privacy note; «Модели на Mac» (new generation, recommended first; «Прошлое поколение» with
  installed/selected/busy Qwen3 + «Ещё N моделей Qwen3»/«Свернуть»; rows: Скачать / Скачивается · X из Y + bar + Отмена /
  Проверяю файлы… / Не удалось скачать + Повторить / Выбрать + inline-confirmed delete / Выбрана); «Облако» (DeepSeek, GLM:
  pill, masked key + «Удалить ключ», model select, GLM region — or secure key field + «Проверить и сохранить» on a worker,
  401 → «Ключ не подошёл: сервер ответил 401»). While shown it watches `ModelsService` (per-model progress), re-scans the
  disk and lists cloud models on appear.
- `llm_row(spec, &ModelState, selected, physical_memory) -> LlmRow { badge, desc, status, error, progress, action:
  LlmAction::{Selected, Use, Download, Cancel, Verifying, Retry(detail)}, fits }` — pure row data shared with onboarding.
- Tests: `cargo test -p sage-app --test engine_ui` (offscreen: segmented/menu/footer/Settings flows on the kit-cloud mock
  + a Hugging Face mock, render timings, thumb animation, en/ru truncation at the 920×620 column; the footer for every
  engine × catalog model at the 246 / 200-pt sidebar; `ENGINE_UI_OUT=<dir>` captures).

## `ui::settings` (SageSettings, W17) — settings mockup concept B «Вкладки сверху»
- `settings_view(&SettingsDeps, tab: &State<SettingsTab>) -> View` — the Settings screen (`Screens::settings`): tab strip
  on top (Основные · ИИ · Речь · Оформление · Git · Обновления · О программе, `SettingsTab::ALL` order) over one centred
  column of cards (max 640; compact paddings below a 760-pt column). Each tab is its own branch (cards removed/inserted
  as a whole, no animation — 1.1.0 had none). The render language is `localization::language()` (the app UI language).
- `SettingsDeps { host: Rc<dyn SettingsHost>, login_item: Arc<dyn LoginItem>, speech: Option<SpeechService> /*None: Речь
  empty*/, ai_cards: Option<Rc<dyn Fn() -> Vec<Vec<CardItem>>>> /*engine_switcher::engine_settings_section; None: ИИ
  empty*/ }` — every side effect goes through these seams (production: `wiring.rs` `ShellSettings` over `AppModel`).
- `SettingsHost` (main thread): `change_vault()` (open panel + vault switch), `vault()`, `git_sync(done)` (through the
  shell's save guard; ignored while one runs), `git_sync_in_flight()`, `git_guard_begin/end()` (around «Подключить»),
  `toast(icon, text, is_error)`, `updater() -> Option<UpdaterService>` (None = updater off).
- `LoginItem: Send + Sync { is_enabled(), set_enabled(on) -> actual }` — called off the main thread; `SystemLoginItem` =
  `kit_platform::login_item` (SMAppService). Tests pass a fake (never a real registration).
- `tab_titles(lang) -> Vec<(SettingsTab, &str)>` — strip labels (tests, visual diff).
- `settings::chrome` — the mockup's card kit, shared with `engine_switcher`: `card`/`dashed_card(Vec<CardItem>)`,
  `CardItem::{Head, Sub, Row}` (+ `CardItem::row(view)`, `From<View>`), `card_head(title, sub)`, `sub_head(caps, note)`,
  `row(title, sub, trailing)`, `stack_row`, `row_text`, `pad`, `more_row(label, action)`, `model_row(ModelRow { tile:
  Tile::{Letters, Glyph}, name, badge, desc, status: Option<Status { text, error }>, progress: Option<(f64, String)>,
  trailing: Option<View>, on, dim })`, `tile`,
  `selected_mark`, `progress_line(fraction, "42 %")`, `btn(label, BtnKind, icon, action)`, `icon_btn`, `pill(text, ok)`,
  `spinner`, `select_field(value, options, selected, on_pick)` (in-tree menu), `field(Binding<String>, placeholder,
  secure, mono, error)`, `ui_font`/`display_font`, `CARD_PAD_X` 18, `CARD_RADIUS` 14, `ChromeExt`.
- `settings::worker::{spawn_then(name, work, done) /*work on a thread, done on main*/, main_only(f)}`;
  `settings::glyphs::{Glyph, glyph(g, size, stroke, color), tab_glyph(tab)}` (mockup line icons).
- Sizes everywhere in Settings (speech rows, model rows, update size/progress) are
  `sage_core::formatting::file_size(bytes, lang)` in the app UI language: ru «37 МБ» / «1,75 ГБ», en «37 MB» / «1.75 GB».
- Test: `cargo test -p sage-app --release --test settings_interaction` (`harness = false`; offscreen TestWindow, scratch
  defaults suite `dev.kslive.sage.tests.SettingsInteraction`, temp vault + local bare git remote, fake GitHub feed for
  the updater, local mock model host for speech downloads via `AsrConfig::download_base`, kit-cloud mock for the ИИ key;
  en/ru no-truncation at 674×576 and 934×716; per-tab switch timing table, < 8 ms asserted in release). Filter by name:
  `… --test settings_interaction -- speech`. `SAGE_SETTINGS_SHOTS=<dir>` also writes every tab (dark/light × ru/en,
  674 pt wide, 2×) for the mockup comparison.

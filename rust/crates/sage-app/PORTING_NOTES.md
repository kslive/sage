# sage-app porting notes

Sections are per module owner (ARCHITECTURE.md §3.2).

## `updater` + `migrations` + release tooling (SageUpdater, W19)

Swift sources: `CoreKit/Sources/Domain/UpdateModels.swift`, `UpdateService/Sources/UpdateService.swift`,
`SettingsFeature/Sources/UpdaterViewModel.swift`, `App/Sources/RootView.swift:25-31,176-181,224-227,541-566`,
`App/Sources/SageApp.swift:16-21`.

Kept from 1.x:
- Feed `kslive/sage`, `per_page=20`, User-Agent `Sage-Updater`; keys `sage.update.auto` (missing = true),
  `sage.update.lastcheck` (CFDate), `sage.update.pending.version` / `.path`, `sage.whatsnew.version`.
- Temp zip `$TMPDIR/sage-update-<UUID>.zip`, staging `<AS>/Sage/PendingUpdate` (same dir the 1.x updater uses).
- Cadence: 6 h throttle on focus / Settings / launch, 24 h poll (`UpdaterTimings::sage_1x`, new in kit-updater);
  check only once the main shell is shown (after onboarding).
- In-app toasts «✓ Update ready · Sage v» + Restart / «↑ Update available · v» + Open; no system notifications.
- Error strings: checksum / noApp / install / everything else → network (`UpdaterViewModel.swift:161-174`).
- Version fallback `"1.0.0"`.

Deliberate differences (from the Ember 2.0 engine, specs/03 §2; PLAN.md §11 lists rollback + running-bundle destination;
the checksum-rule change, the two new error strings and M1's stale-pending cleanup are proposed additions):
- Swap `.new/.bak` with rollback + launch self-heal instead of `rm -rf; ditto` (1.x has no rollback).
- Destination = the resolved running bundle, guarded by bundle id (1.x hard-codes `/Applications/Sage.app`).
- 2.x checksum rule: sidecar first, labelled/bounded body hash, 65+ hex runs rejected, no hash → error (1.x: first
  64-hex run anywhere, sidecar only without a body hash, no hash → installed unverified). Release bodies satisfy both:
  `scripts/release-check.sh` (rules `body.1x-checksum`, `body.single-hex-run`, `body.2x-checksum`, `feed.*`).
- What's New for 2.0.x: `GET …/releases/tags/v<ver>` (1.x scanned the `/releases` list); 1.x → 2.0 shows the built-in
  showcase (M9).
- Download cancel works; streamed hashing; unknown length → fraction 0.
- Two new error strings: missing checksum, translocated app (drafts, `Key::SettingsUpdateErr{MissingChecksum,Translocated}`).

Migrations (ARCHITECTURE.md §8.3): M1 also drops a stale pending update whose staged app vanished (1.x would keep
the keys; 2.x ignores such a path anyway). M8 registers the login item once (1.x re-registered at every launch while
`sage.gen.launch` was on — the deliberate fix in PLAN.md). M9 records the version for a fresh install at first launch
(1.x did it when onboarding completed — same result).

Release rehearsal: `tools/swift-updater-1x` compiles the shipped `UpdateModels.swift` + `UpdateService.swift` of
`v1.0.3` (identical for v1.0.0–v1.0.3, `sources.lock`) and `v1.1.0` with two build-time substitutions inside `arm()`
(destination dir, relaunch opener → temp); feed answered in-process for `URLSession.shared`, assets from 127.0.0.1,
staging under `CFFIXED_USER_HOME`, pending keys in memory. The harness refuses any path outside temp `*.noindex` dirs.

## Shell (SageShell, W14)

- Sources: `App/Sources/{SageApp, RootView, SageCommands}.swift`, `AppShellFeature/Sources/*`. Router, toast center,
  task registry glue and git auto-sync live in `model/`; views in `ui/{shell,sidebar,titlebar,toasts,tray}.rs`.
- Single main window: the WindowGroup's ⌘N mirroring window is dropped (decision). Window ▸ «Sage» reopens it.
- Tree: `TreeSnapshot` children are already in the by-name order, so `Name` sort needs no work and `Modified` is a
  stable sort by `newest_descendant` (ties keep the by-name order = Swift). Only expanded folders are visited.
- Deletes: single item asks (NSAlert sheet, destructive default); the multi-selection deletes without a prompt (1.1.0
  `deleteMany`). The open note is flushed before trashing; the 130/250 ms sleeps of 1.1.0 are unnecessary (the vault
  rebuilds its snapshot synchronously on own operations).
- Rename/move of a folder containing the open note (deliberate fix, PLAN §11): 1.1.0 re-selected only on an exact path
  match → the note closed. 2.0 keeps it open at the new path (no close in between: `sync_tree` treats paths inside an
  in-flight shell move as present until `paths_moved` re-points them); the chat context, the visible chat's scope and
  stored chats bound to the folder/note move with it. Unsaved typing during the op lands at the new path (editor
  carry-over). Agent moves/renames (tool calls and their undo) take the same path via `ChatHooks::agent_moves`;
  renames by other apps (Finder, git) still close the note as in 1.1.0.
- The voice overlay covers the chat only (1.1.0 `VoiceOrbOverlay` in the chat view) — the chat panel owns it.
- Onboarding view is built on first show (onboarded users never construct it).
- Search «Recent» = real recents (`sage.search.recents`, absolute paths, ≤ 6 per vault), pushed on every note open,
  rewritten on rename, pruned on delete (decision).
- Git auto-sync is forced off in the dev flavor (ARCHITECTURE §4). An AI answer finishing schedules the on-change sync
  (1.1.0 `.sageVaultChanged` from the tool executor).
- Tree keyboard focus: SwiftUI's focusable ScrollView is modelled as «focused by a click on a row» + «first responder is
  not a text field / WKWebView»; ↑↓/⇧↑↓/Return/Delete then go to the tree.
- Status item = `MenuBarExtra(.window)` via kit-ui `StatusPanel`; removed from the menu bar in QA runs.
- Deep links: dev flavor registers `sage-rs://` only, so it never steals the installed app's `sage://` links.

## Onboarding + What's New 2.0 (SageFirstRun, W18)

- The preview lays out labels at native point sizes within the available width.
  Selection shows the catalog's context length and memory guidance. Generation
  rates and the three performance tiles use the Sage sample described in
  `docs/rust-port/PERFORMANCE.md`. Updates can replay the tour independently of
  the updater and the one-time upgrade announcement.
- Sources: 1.1.0 `OnboardingFeature/Sources/OnboardingView{,Model}.swift`, `App/Sources/{RootView,WhatsNewOverlay}.swift`;
  layout/motion = owner-picked mockups `docs/rust-port/mockups/first-run/{onboarding-b,whats-new-b}.html` + `assets/*.js`
  (CSS values and timeline copied; curves = SageMotion + mockup springs `spring(response, damping)`).
- Kept from 1.1.0: 5 steps, Back on steps 2–4, folder required, sequential downloads (model, then speech) with Retry,
  `finish()` writes vault path + plain bookmark, `sage.model.llm`, `sage.onboarded = true` and marks What's New seen;
  2.0.x patches show the old release-notes card 1:1.
- 2.0 changes: engine step «На Mac | DeepSeek | GLM» (key validated + stored by `EngineStore::set_key`, models from
  `GET /models`, GLM region shown), new-generation models only (Qwen3 stays in Settings), models over this Mac's memory
  dimmed with the red «Needs N GB» line, TinyASR/GigaAM/none (Intel: TinyASR dimmed + inert, GigaAM recommended), honest
  byte progress over both downloads (real totals replace speech estimates, speed over a 3 s window, ETA), nothing to
  download → «Всё готово!» at once, two «Попробуйте спросить» prompts (finish + `first_prompt`), explicit `sage.model.llm`,
  `sage.speech.model` and `sage.ai.engine` (written unless it is already the explicit choice).
- Live preview: the picked folder is scanned once with `sage_vault::Vault` (watcher off) on a worker; the scripted «ПРИМЕР»
  asks about the top-level folder with the most subfolders (then most notes) and lists its real subfolders — never a model
  call. Russian copy avoids case declension of folder names («В папке «X» …»).
- Mockup deviations: the What's New headline tail is solid accent (kit-ui text spans take colours, not gradients); the
  answer streams word by word with one-shot 22 ms timers (≈ 0.4 s, no per-word fade); the download ring keeps 1.1.0's
  `CircularProgress` ⚠️ error centre (SageDesign component); size/speed text is decimal (10^6) with the UI language's
  decimal separator (1.1.0 used `ByteCountFormatter` in the system locale).
- Motion: every animation is a one-shot CA transaction; the only loop is the OnboardingBackground blob (render server);
  the leaving step pane keeps its layers (same identity, zero layout height) instead of being rebuilt; Reduce Motion =
  final states and an immediate hand-off.

## Chat transcript (SageChatView, W11)

- Appended words use a range mask. Animating the bounds of the whole paragraph also scaled the earlier glyphs and the caret. On completion, a regular crossfade would paint the step and engine captions twice in the same space. `Transition::opacity_from(0.64).insertion_only()` removes the previous caption immediately and brightens the new one. The disclosure stays above the clipped detail rows while the user expands or folds them.

- 1.1.0 `ChatView.swift` kept parts: user bubble (accent, max 480, radii 14/14/4/14, `Spacer(minLength: 40)`), ✦ avatar 27/`acs`/`Radius.xs`, document-style answer, thinking row with `TypingDots` in a `bg2` card, error colours (`error` 8 %/28 %), empty state (52 tile, 19 bold title, 13 body ≤ 300, 3 chips ≤ 300 — `SuggestionChip` hover changes its own fill). `isStatusLine` chips (📁📄✍️✏️🗑 prefixes) are gone: 2.0 tool activity is the trace.
- Blocks: 1.1.0 `MarkdownService.render` line rules (paragraph lines joined by a space, `- [ ]`/`- [x]`, `>` runs → quote/callout, `|` + separator row → table, ``` fences) with 2.0 additions (spec 06 §3.2): nesting by an indent stack (2- or 4-space styles), ordered `1)` markers, task items at any depth, `~~~` fences, table column alignment from the separator row, numeric columns right-aligned with tabular digits, horizontal scroll when wider than the column, max 200 rows. Block ids are ordinals (stable while streaming) instead of 1.1.0's content-derived ids.
- Streaming uses a Core Animation mask over appended glyphs (≤ 120 ms).
  Existing text and the accent caret `▏` stay opaque at their natural size.
  The first response can use Cyrillic fallback fonts, so opening the transcript
  prepares its heading and body fonts on a worker.
- Highlight colours from the chat mockup (`--c-key/str/num/com/punc`); scope → class: comment > string > constant.numeric/language/character > keyword/storage/entity.name.tag/support.type > punctuation.
- Diff card: line numbers derived from `@@` hunk headers of `DiffPreview`; word-level marks = common prefix/suffix of equal-length removed→added runs.
- A delete (or other op) the user confirmed in the dock counts as reviewed: its change node does not keep the trace open.

## Chat panel (SageChatPanel, W12)

- The two side panes move their clipped layers. Reversal reads presentation
  positions. The transcript keeps a stable line width across the slide, so
  paragraphs and the composer travel together. Narrow panels use a scrim.
  Closing keeps the existing pane alive through the animation, with retirement
  cancelled on a reversal. Reduce Motion applies the final state immediately.
- Sources: 1.1.0 `ChatView.swift` header/input/history curtain + `ChatViewModel.swift` (send/stop/history/context); layout
  and new components = concept B mockup (`docs/rust-port/mockups/chat/concept-b.html` CSS values copied: header 44,
  rail 240, composer radius 16 / padding 8·8·7·10, pills 24/7, chip 26/13, round buttons 30, dock radius 12).
- Return key (deliberate change, orchestrator decision → PLAN §11): ↩ sends, ⇧↩ and ⌥↩ insert a new line
  (`ReturnKey::ShiftNewline`); 1.1.0 (probed by KitComposer) sent on ⇧↩ too. Hint «⇧↩ — новая строка» while typing.
- 1.1.0 history «curtain» → chats rail (spec 06 §2). Sections use 1.1.0 `ChatHistory.group` (today/yesterday/earlier) +
  «Закреплённые» on top; titles = first user message ≤ 60 chars (store rule). A new chat is stored on its first message
  (1.1.0 created the session lazily too), so the rail never fills with empty chats.
- Scope (decision 2): follows the open note's folder / selected folder until the user picks one (×, picker, per-context
  ask, a stored chat) — then it is the chat's own `context` (persisted with `set_context`). Root = whole vault.
- Esc order: model menu → popover → dock (= Отмена) → inline rename → stop → cancel ✎ → unfocus (1.1.0: stop → unfocus).
- Popovers (@, /, scope picker, header ⋯) are in-tree views above the composer, not `NSPopover`s: they work in parked
  windows (interaction tests) and match the mockup's `.pop`. The model chip popover is SageEngineUI's.
- Rename / delete of a chat: inline field / confirm in the dock place (1.1.0 had «Очистить чат» only).
- Streaming hop: one `TurnPipe` per turn folds `AgentEvent`s with the runtime's `MessageFolder` off main; main gets one
  coalesced batch per ≤ 33 ms (immediately for confirm/end) and swaps in only that message.

## Editor (SageEditor, W15)

- Source: `EditorFeature` (EditorView/EditorViewModel/WebEditorView/LinkInsertViewModel + 62 Swift tests ported:
  EditorViewModel save/switch/epoch/carry-over/git-sync/inline cases, WebEditorTests 11, LinkInsertViewModelTests 10;
  inline intent/pure deletion live in `sage_core::inline_intent`). `editor-src` moved to `rust/editor-src` (65 JS tests
  kept + 11 new); `editor.js` sha-256 `57ab7753bd55785a3245f2187334d3ffc68a03a36c057a8605e6558c89cf47b6`
  (esbuild 0.25.12, lockfile of 1.1.0).
- Web view lifetime (deliberate, decisions): 1.1.0 recreated the `WKWebView` with the editor (`.id(vault)`, Settings
  replaced the editor → reload). 2.0: one per window, pre-warmed at launch, never recreated; Settings/chat keep it
  mounted (shell) or re-parent it (container `NativeSpec`, Ember 2.0 technique).
- Zh: editor-src had no Chinese; the slash labels came from Swift `Strings.Slash` (zh dropped with the localization).
  New in-web labels (`toChat`, `blkAskChat`, `fmProps` — 1.1.0 hard-coded «Свойства») come from `sageSetStrings`.
  The Russian fallback «ссылка» of link labels is kept (1.1.0 parity, also in `build_link`).
- Spellcheck (deliberate fix): CM6 forces `spellcheck="false"` on its content; `sage.gen.spell` is now applied through a
  `contentAttributes` compartment (`sageSetSpellcheck`), surviving `sageSetDoc`.
- Switch pull (perf, same safety): 1.1.0 fetched the whole document (`sageGetDoc`) on every switch (JSON of the full
  text on main). 2.0 `sageDocState()` returns the text only when the JS debounce holds unsent edits (and cancels that
  timer); every `doc` message carries a send `seq`, so a tail dropped by the epoch filter (`seq` > applied) triggers the
  1.1.0 full pull. `sageSetDoc`'s JS literal and the disk snapshot are built on the worker.
- Open parse (perf): 1.1.0 `forceParsing(doc.length, 100 ms)` made a 1 MB note take ~100 ms to appear; 2.0 parses the
  first screens synchronously (`viewport.to + 20 000` chars, 40 ms budget); CM6 parses the rest in the background.
- Saves: worker writes and main-thread flushes share one write sequence under a lock — a debounced write still queued
  can never land after a newer flush (test `stale_worker_write_never_lands_after_newer_flush`). `flush_save` never
  recreates a vanished file (1.1.0 `fileExists` guard); the rename carry-over uses that result instead of a second stat.
- Reconcile: re-checks «no typing since the read» on main before replacing the text (1.1.0 did not re-check after its
  await). Quit: `flush_all` pulls the JS tail first (1.1.0 `sageFlushAll` lost up to 1 s of typing).
- Typing right after open (bug fix, found by the offscreen stress test): 1.1.0 kept `suppress` on for 30 ms after
  `sageSetDoc` via `setTimeout`, so an edit in that window never scheduled a `doc` send (1.1.0 masked it only because the
  switch pulled the whole buffer). The flag is now cleared synchronously (the programmatic transactions are synchronous).
- Images: `sageimg://` refuses paths outside the vault (incl. symlinks out) and reads files > 256 KB on a thread; MIME
  table = 1.1.0.
- Inline AI: on `Agent::inline` (same engine, no tools); deltas coalesced to ≤ 30 Hz; per-note stash + generation port
  of `runAI`/`dismissAI`; `AITaskRegistry` updates come from the agent's TaskEvents (shell marks read).
- ⌘L / «В чат» / slash «Спросить в чате» (specs/06 §6.4): quote = selection with 1-based lines, or the paragraph under
  the caret; empty → chat opens without a quote.
- Outline = simple toggle (`sage.outline.open`, decision) instead of the A/B variant; rail content as variant B.
- Measured (M5 Pro, release, offscreen, `editor_switch_bench`): editor ready 268 ms after `new`; first open main
  0.4 ms; switch main p95 0.14 ms (10 KB) / 2.6 ms (1 MB) / 10.9 ms (5 MB); visible p95 6.8 / 12.3 / 38.0 ms;
  `doc` message Rust handling 1 MB 0.09 ms (WebKit/kit-ui message decoding before it is not included).

## Search palette (SageSearch UI, W04)

- Sources: `SearchFeature/Sources/{SearchView, SearchViewModel}.swift` (+ 5 Swift tests, covered by `tests/search_palette.rs`
  and `sage_vault::search` tests); wiring `App/Sources/RootView.swift:114-128`.
- Retained the 250 ms debounce, 20-row cap and 1.1.0 results (`SearchIndex::palette`).
  A pending query keeps the current list in place with a searching label and
  spinner. Skeletons are used for an empty list. Keyboard and click actions
  check freshness before opening a file or revealing a folder.
- Decision: «Recent» = real recents (stored list, else the 6 newest notes).
- 2.0 additions, appended only after the 1.1.0 rows while there is room (owner to confirm): date rows for date
  expressions («вчера», «за ноябрь», `2026-11-03`; snippet = the date), loose name matches for notes AND folders (all
  words, one/two typos, fuzzy subsequence ≥ 3 chars); folder rows and the folder chip reveal the folder in the sidebar,
  ⌘↩ reveals the selected row's folder; the list scrolls to the keyboard selection (1.1.0 left it off-screen).
- Matching and first-page label rendering run on a worker. The 420 pt list
  fits shorter content, keeps a one-row margin and scrolls to off-screen keyboard
  selections. The first mount focuses the field before the recents update.

## Engine switcher (SageEngines, W10)
- Sources: 1.1.0 had no switcher — `SettingsFeature` DeepSeek block (key field, «Проверить и сохранить», delete, model
  picker), `SettingsView` model list (Download / progress / «активна» / delete alert), `SidebarView.swift:405-450` footer
  (model name + «работает локально» / «облако DeepSeek»). Visual targets: approved chat mockup concept B
  (`concept-b-engine-*`) and settings mockup B (`png/b/*-ai*`).
- 2.0 (decisions 5–7, specs/02 R21–R23): one global engine «На Mac | DeepSeek | GLM» always visible in the chat header
  (SageSegmented, accent thumb with the SageSegmented matchedGeometry/smooth 0.2 s animation) + a model chip menu + the
  same choice in the sidebar footer and Settings tiles; switches apply to the next request.
- Not-ready engines: the segmented/footer never switch to them (dimmed + dot → «Подключить…» / «Скачать…» into Settings ›
  ИИ); a Settings tile still selects them on purpose (the cards right below show the missing key/model) — the selected
  engine then reads «Нужен ключ» / «Подключить…» everywhere, never a silent fallback.
- Menus are in-tree overlays with a full-window dismiss layer instead of `NSPopover`: one render to open (measured < 8 ms),
  testable offscreen, same look as the mockup card; Esc is handled by the host panel.
- Model deletion confirms inline in the row («Удалить Qwen3 8B DWQ?» · Удалить · Отмена) instead of an alert; the selected
  model has no delete (1.1.0 same). Download failure text and progress wording are the approved mockup copy; sizes use
  `sage_core::formatting::file_size(bytes, lang)` in the app UI language like the speech rows (see Settings below).
- GLM key field placeholder «API-ключ Z.ai или BigModel», region line «BigModel · Китай» / «Z.ai · международный» (the
  global wording is a draft — the mockup only shows the China case).

## Settings (SageSettings, W17)
- Sources: 1.1.0 `SettingsFeature/Sources/{SettingsView,SettingsViewModel}.swift` (behaviour of every row, cited per tab
  module), `UpdaterViewModel`; layout = owner-picked mockup concept B «Вкладки сверху»
  (`docs/rust-port/mockups/settings/concept-b.html` + `common.css`/`common.js`, PNGs `png/b/*`): CSS metrics copied into
  `ui::settings::chrome` (card r14 / pad 18, rows, model rows, buttons, pills, select field), `ui::settings::glyphs`
  holds the mockup's line icons.
- 1.1.0 left nav + plain rows → a tab strip on top (7 tabs, min width 74, icon over label) and one centred column of
  cards (max 640). Tabs: Основные (language live, folder + «Изменить», launch at login, spell check), ИИ
  (`engine_switcher::engine_settings_section` cards: engine tiles, models on this Mac incl. the previous-generation Qwen3,
  DeepSeek/GLM keys + model choice + GLM region), Речь (TinyASR / GigaAM v3 / «Без голосового ввода» + recognition
  language; Whisper gone), Оформление (theme cards with previews, five accents), Git (connected / not connected),
  Обновления (every updater phase, honest bytes from `UpdaterService::download_progress`), О программе (real macOS
  version + chip instead of 1.1.0's literal «macOS · Apple Silicon»). No MCP section (decision 8: MCP is internal).
- Tab switch = branch identity per tab (`switch tab`), no animation (1.1.0 had none); measured < 8 ms main thread in
  release per tab (`settings_interaction::tabs_switch_fast` prints the table).
- Side effects: git connect/sync/disconnect and the login item run on workers (`worker::spawn_then`; SMAppService is XPC),
  syncs go through the shell's save guard (`SettingsHost::git_sync`); launch at login persists the wish and shows the
  ACTUAL `SMAppService` state; the macOS version is read once on a worker when Settings opens.
- Speech model deletion keeps 1.1.0's confirmation alert (in-window dialog over a scrim, `«name»` message, Delete
  destructive/default); AI model deletion confirms inline in the row (engine switcher).
- Deliberate fix: sizes («37 МБ», «1,75 ГБ», «Скачивается · 12,3 МБ из 230 МБ», update size/progress) follow the APP UI
  language, not the system locale — `sage_core::formatting::file_size(bytes, lang)` reproduces `ByteCountFormatter`
  (`[.useMB, .useGB]`, `.file`: decimal, MB ≤ 1 decimal, GB ≤ 2, half-up, trailing zeros dropped, 1000 MB → «1 GB»;
  measured on macOS 26) with ru «МБ/ГБ» + «,» + NBSP grouping and en «MB/GB» + «.» + «,». 1.1.0 called the system
  formatter, whose units come from the process localization and separators from the system locale, so a ru UI on an
  en Mac read «37 MB». Zero reads «0 МБ» instead of «Zero KB».
- New copy = drafts in `sage-core/gen/strings.2_0.d/w17-settings.json` (tab labels ИИ/Речь/Git, «Выбрана»/«Выбрано»/
  «Выбрать», speech-off description, two download-progress lines); everything else is approved 1.1.0 text.
- Testability seams: `SettingsHost`, `LoginItem` (fake in tests), `SpeechService` with `AsrConfig::download_base` (local
  mock model host), `UpdaterService` on a fake GitHub feed, `EngineStore` on the kit-cloud mock.

## Shell performance (SageShellPerf, W14)
- Budgets are asserted in release only (`cargo test --release -p sage-app --test shell -- perf_`): main-thread CPU (`CLOCK_THREAD_CPUTIME_ID`, main thread at user-interactive QoS) of the whole operation incl. every render; route switch / expand < 8 ms, scroll frame ≤ 2 ms (hit test + clip move + coalesced render; synthesized wheel events are not timed: they cost a WindowServer round trip), flatten ≤ 5 ms, idle renders 0 (all builds).
- Rows: `ui::sidebar::row_visual(&RowLook)` is the pure `FileRow` body (also used by `ui::shell_preview` for the visual diff); glyphs are not hit-testable (a stroked-path hit test per row per pointer event); one padding, guides + accent bar in one leading overlay, no fade/hit modifiers on an empty status slot.
- Visual diff: `shell` area of `tools/sage-visual-diff` ⇄ `tools/swiftui-ref-sage/Sources/ShellCases.swift` (sidebar, empty-vault sidebar, row AI states, titlebar ×3; dark + light).

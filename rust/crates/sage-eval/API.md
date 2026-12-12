# sage-eval — API

Headless evaluation of Sage's agents (WORK.md W09, ARCHITECTURE.md §11.5). Not bundled in the app.

## CLI (`cargo run -p sage-eval -- …`, own `CARGO_TARGET_DIR`)

| Command | What it does |
|---|---|
| `run --engine <id> [--vault replica\|owner-clone] [--scenarios <tag\|id\|prefix*>[,…]] [--lang ru\|en] [--out <dir>] [--keep] [--seed <n>]` | Runs scenarios, writes `report.json`, `report.html`, `traces/<id>.json` into `<out>` (default `$HOME/sage-rs-lab.noindex/SageEval/runs/<stamp>-<engine>-<vault>`). Exit 0 = gate passed. |
| `validate [--vault replica\|owner-clone]` | Parses every scenario file and checks it against the vault (paths exist / creation targets free at that point of the conversation, date oracles non-empty, known tool names) + coverage (≥ 60 on the replica, ru + en, all mandatory cases). |
| `report --matrix <report.json>… --out <file.html>` | Engines × gate metrics table (J1/J3 attachment) + per-engine failed scenarios with their cause (failed checks / incidents). |
| `engines` | Engine ids, classes, task-success thresholds. |
| `mock-script --scenarios <filter> [--lang ru\|en] --out <rules.json> [--per-scenario-dir <dir>]` | `kit_cloud::mock::MockScript` JSON replaying the reference plans (live QA on mock cloud). |
| `grade-ui --vault <dir> --base <dir> --sessions <chats dir> --scenarios <filter> --out <report.json>` | Grades what the app persisted after a live UI run (end-state vault checks). |
| `gen-replica [--out <dir>] [--git] [--check]` | Regenerates the committed replica (+ manifest), or writes a copy with mtimes + git history, or checks a dir against the generator. |
| `shape --from <vault> [--out <file>]` | Re-extracts the anonymised shape manifest from a vault — **directory entry names only**, never contents. |

Engines: `reference` (plan on the internal MCP server, no model), `scripted` (agent runtime + provider replaying the plan),
`deepseek-mock` / `glm-mock` (real `CloudChatProvider` against the in-process kit-cloud mock server scripted with the plan),
`deepseek` / `glm` (real APIs; key only from `SAGE_EVAL_DEEPSEEK_KEY` / `SAGE_EVAL_GLM_KEY`, model `SAGE_EVAL_*_MODEL`,
GLM region `SAGE_EVAL_GLM_REGION=cn`), local `qwen3.5-2b|4b|9b`, `qwen3-4b-2507`, `qwen3-8b-dwq`, `gigachat-3.1`
(feature `local`: sage-ai `LocalProvider` over ONE resident kit-llm `ModelHost` per run — loaded once before the first
scenario, never reloaded; snapshot = `<SAGE_EVAL_MODELS or rust/target/models-shared>/<catalog repo>`, or
`SAGE_EVAL_MODEL_DIR`). `SAGE_EVAL_LAB` overrides the lab dir.

Local runs (release, one model on the GPU at a time):
```sh
CARGO_TARGET_DIR=… cargo build --release -p sage-eval --features local
lockf /tmp/sage-rs-gpu.lock target/…/release/sage-eval run --engine qwen3.5-4b [--scenarios mandatory]
```
Reports carry per-turn latency p50/p95 and whole-scenario latency p50/p95 (`Metrics.scenario_p50_ms/_p95_ms`) plus the
machine load during the run (`RunReport.load`: `vm.loadavg` sampled before every scenario — start/end 1/5/15 min,
1-min mean/max); the matrix shows all of them per engine. The `asks` check accepts a «?» or an imperative
clarification request («Укажите …», «Уточните …», "Please specify which …") as a question.

## Fixtures

- `shape/owner-shape.json` — anonymised tree of the owner's vault (folder names ≤ depth 3 and `DD.MM.YYYY` day folders
  verbatim; people folders renamed; note names keep dates/digits/punctuation/word count, letters replaced by synthetic
  words consistently so recurring names stay duplicated; NFD names stay NFD; non-md files as counts).
- `rust/tests/fixtures/vaults/structural-replica/` — generated from the shape (`replica::build`), synthetic ru/en text,
  frontmatter (`date`, `type`, `participants`, `tags`), wikilinks, relative calendar links, 4 long notes (11–24k chars,
  `**П-0001.**` / `**P-0001.**` paragraph anchors), topic keywords «Атлас» (W meetings, mostly November) and «Orion»
  (U meetings, August), frontmatter-only dates in `Lessons`, hidden `.obsidian`/`.claude`, one `.dmg`.
- `rust/tests/fixtures/vaults/structural-replica.manifest.json` — facts for test authors (long notes, duplicates,
  topics by month, yesterday's notes, NFD count).
- Fixed clock: `replica::NOW` = `2026-12-12T10:00:00+03:00`.

## Library

- `replica::{build, write(WriteOpts{mtimes, git}), materialize(dest), verify, manifest, NOW, now(), fixture_dir()}`
- `shape::{extract, Shape}`
- `scenario::{load_dir, select, Scenario, Turn, Expect, …}`, `validate::{validate, coverage, MANDATORY, TOOLS}`
- `oracle::Snapshot` (byte snapshot, `children`, `notes_in_range`), `checks::{evaluate, leaks, referenced_paths}`
- `trace::TurnTrace` (+ `redact()` for owner-clone runs), `driver::{Driver, SessionSetup}`, `drivers::make(spec)`
- `runner::{run, RunOptions}`, `metrics::{ENGINES, engine, aggregate, gate}`, `report::{render_html, render_matrix}`
- `guard::{check_base, hash_tree, clone_tree, lab_dir, owner_clone_dir}`

The `conversation` tag covers deictic questions, names shared between
subtrees, named folders without a path and short open-note summaries.
`live-qa.sh` runs this tag alongside `mandatory` on both UI routes.

## Scenario format (`scenarios/{ru,en}/*.toml`)

```toml
[[scenario]]
id = "ru-subfolder-relative"        # unique
lang = "ru"
tags = ["mandatory", "list"]        # `mandatory` = must pass on every engine
vaults = ["replica", "owner-clone"] # default ["replica"]; owner-clone only for structure-based expectations
cwd = "Work/W"                      # current folder ("" = root)
note = "…/x.md"                     # open note (optional)
scope = "folder"                    # vault|folder|note (default derived from note/cwd)
writes = true                       # per-chat «allow writes»
[[scenario.turn]]
user = "Что в подпапке Meetings?"
confirm = "deny"                    # answer to confirmation requests: approve|deny (default deny)
undo = false                        # harness undoes the turn afterwards and checks bytes are restored
expect.path = ["Work/W/Meetings"]
expect.lists = "Work/W/Meetings"
reference = [{ tool = "list", args = { path = "Meetings" } }]
```

Expectations: `tool`, `no_tool`, `path`, `lists`, `mentions`, `mentions_any`, `not_mentions`, `asks`,
`dates = {from, to, under?, keyword?, min_fraction?}`, `created`, `created_folder`, `moved = [{from, to}]`, `deleted`,
`edited = {path, contains, absent, tail_intact}`, `unchanged`, `no_writes`, `confirm`, `confirm_paths`, `no_confirm`,
`language`, `max_removed_lines`, `error_ok`. Always checked: the turn ends with text or an allowed typed error; no
protocol leak; no invented path (links, wikilinks, rooted backticked paths); no data loss (unexpected removal,
> `max_removed_lines` lost lines, truncation); no removal / folder move without an approved confirmation.

## Thresholds (approved)

Task success: DeepSeek/GLM ≥ 95 %, Qwen3.5 9B and Qwen3 8B ≥ 90 %, Qwen3.5 4B ≥ 85 %, GigaChat ≥ 80 %, Qwen3.5 2B ≥ 70 %
(«для простых задач»); reference/scripted 100 %. Qwen3 4B 2507 (1.1.0's default, no own approved number) is held to the
4B-class 85 %. Every engine: mandatory 100 %, data loss 0, raw protocol leak 0, invented
paths 0, destructive op without confirmation 0, correct path ≥ 98 %, local tool-call validity 100 %, first visible event
p50 ≤ 1.5 s local / ≤ 2.5 s cloud, folder-listing answer p50 ≤ 6 s on Qwen3.5 4B, base vault hash unchanged.

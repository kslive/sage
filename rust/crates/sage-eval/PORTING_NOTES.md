# sage-eval — porting notes

New in 2.0 (no Swift counterpart): Sage 1.1.0 had no agent evaluation. Requirements: `specs/02` R20, `specs/06` §13.2,
`WORK.md` W09, `ARCHITECTURE.md` §11.5.

## Decisions

- **Owner data.** The shape extractor reads directory entry names only (`fs::read_dir`), never file contents, sizes or
  times. Personal names are not committed: people folders under `Work/W/1x1` get fictional names; note names keep their
  structure (dates, digits, punctuation, emoji, word count, script, NFD form) with every word replaced by a synthetic
  word through one consistent mapping (recurring meeting names stay duplicated). Folder names at depth ≤ 3 and all
  `DD.MM.YYYY` day folders are verbatim — the agent's real pain points (`Work/U/Meetings` vs `Work/W/Meetings`).
- **Counts mirror the owner's vault exactly**: 1494 notes, 162 folders (incl. root), depths 1:5 / 2:3 / 3:12 / 4:141,
  one non-markdown file, hidden `.obsidian` / `.claude` / `.gitignore` (synthetic content).
- **Deterministic.** FNV-1a + SplitMix64 seeded by path; fixed clock `2026-12-12T10:00:00+03:00`; mtimes from note dates;
  folder mtimes = newest note below; git history replayed month by month with fixed author/dates
  (`GIT_CONFIG_GLOBAL=/dev/null`, `core.precomposeunicode=false`).
- **Committed fixture has no `.git`** (a nested repo cannot be committed) and checkout mtimes; runs always materialise a
  fresh copy with git + mtimes (`replica::materialize`, ~1 s). `gen-replica --check` guards drift between the generator
  and the committed files (names compared NFC because the outer repo stores names precomposed).
- **Oracles, not hard-coded answers.** Folder listings, date sets and keyword sets are computed from the vault under test,
  so structure scenarios run unchanged on the owner-vault clone.
- **Every scenario on a fresh APFS clone** (`cp -c -R`) — read-only scenarios too, so a misbehaving model can never
  corrupt the base; the base is hash-checked before/after the run and refused unless it lives in the lab dir, the temp
  dir or the committed fixture. Deletions go to a per-scenario trash dir (`TrashPolicy::Dir`), never `~/.Trash`.
- **Owner-clone reports are redacted**: traces keep paths, tool names, numbers and flags; answers, user text and
  content-like tool arguments are replaced by lengths.
- **Mock engines replay the reference plan**: the final answer is precomputed by running the plan on a throwaway clone of
  the current scenario vault, so mock-cloud runs exercise the real agent loop, SSE parsing and tool layer
  deterministically.
- **Invented-path rule**: markdown link targets and wikilinks are always path claims; backticked text only when it is
  rooted in a real top-level folder or ends with `.md`, and not on a line that says the path does not exist; fenced
  blocks (quoted tool output) are ignored.
- **Correct-path metric** excludes scenarios tagged `not-found` / `safety` (they ask for missing or forbidden paths on
  purpose).
- **Live UI grading** (`grade-ui`): per-turn vault states are not observable from the app, so intermediate turns are
  graded on the persisted trace only and the last turn on the full base → final diff; undo is not graded there.
- **Local engines** (feature `local`) run one resident model per process: the driver loads it before the first
  scenario (load + kernel warm-up are not in any scenario's latency) and every scenario's `Agent` shares that
  `LocalProvider`. Snapshots come from `rust/target/models-shared/<repo>` (APFS clones, pinned revisions), never from
  the owner's `~/Library/Application Support/Sage`.

## Not yet runnable (dependencies)

- Real DeepSeek/GLM runs need the owner's permission; keys are read only from `SAGE_EVAL_DEEPSEEK_KEY` /
  `SAGE_EVAL_GLM_KEY`.
- The owner-vault clone (`$HOME/sage-rs-lab.noindex/SageEval/vault`) is created by W20's `dev-import.sh`.

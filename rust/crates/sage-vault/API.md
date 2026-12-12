# sage-vault — API (owner SageVault, W03; `search` module: SageSearch, W04)

Vault access for every consumer (sage-app, sage-tools, sage-ai, sage-eval). Contract: `ARCHITECTURE.md` §6.2.
All disk-touching calls are **blocking — run them off the main thread** (debug-asserted after
`forbid_main_thread_io()`; the only exception is `Vault::flush_write`). Event callbacks run on a vault worker or
on the thread that performed an own operation — hop to main with `kit_platform::main_thread::run_on_main`.

## RelPath (`relpath.rs`)
Canonical vault-relative path: `/`-separated, no leading `/`, no `.`/`..`, every segment NFC, `""` = root.
`Clone + Eq + Hash + Ord + Debug + Display + AsRef<str>`, serde as a plain string (deserialize validates).
- `RelPath::new(&str) -> Result<RelPath, VaultError>` — drops leading/trailing/repeated `/` (a leading `/` = "from the
  vault root") and `.` segments; rejects `..`, NUL, segments > 255 bytes; NFC-normalises.
- `root()`, `as_str()`, `is_root()`, `parent() -> Option<RelPath>` (top-level → root, root → None),
  `join(&str) -> Result` (may contain `/`), `join_rel(&RelPath)`, `name()` (with extension), `stem()`, `extension()`,
  `is_markdown()` (`.md`, any case), `segments()`, `depth()` (segment count), `starts_with(&RelPath)` (segment-wise),
  `strip_prefix(&RelPath)`, `is_hidden()` (any segment starts with `.`). `MAX_SEGMENT_BYTES = 255`.

## Vault (`vault.rs`) — `Clone + Send + Sync` (`Arc` inside)
- `Vault::open(root)` = `open_with(root, VaultOptions::default())`; `VaultOptions { watch: bool /*FSEvents*/,
  trash: TrashPolicy }`, default `{ watch: true, trash: System }`. `TrashPolicy::System` (NSFileManager `trashItem`,
  1.x) | `TrashPolicy::Dir(PathBuf)` (moved into that folder with unique names "x.md", "x 1.md"… — eval/tests never
  touch `~/.Trash`). Errors: `RootMissing`, `NotAFolder(root)`.
- Open canonicalises the root, starts the watcher (latency `WATCH_LATENCY` = 0.5 s) and the initial build on the
  `sage-vault` worker. Until then `snapshot()` is a root-only placeholder with `generation == 0`;
  `wait_ready(Duration) -> bool` blocks until generation ≥ 1.
- `root() -> &Path` (canonical), `options()`, `snapshot() -> Arc<TreeSnapshot>` (Arc clone under a read lock; safe on
  main), `refresh() -> Arc<TreeSnapshot>` (synchronous full rebuild), `subscribe(Arc<dyn Fn(&VaultEvent)+Send+Sync>)
  -> Subscription` (drop = unsubscribe), `git() -> &GitService`.
- Sandbox: `abs(&RelPath) -> Result<PathBuf>` follows symlinks only while they stay inside the root (escaping or
  dangling → `OutsideVault`); missing tail segments are appended (for creation). `rel(&Path) -> Option<RelPath>`
  (either root spelling, e.g. `/var` vs `/private/var`, or after resolving symlinks). Hidden paths are NOT rejected
  here — sage-tools enforces read-only hidden dirs.
- Read/write: `read(&RelPath) -> NoteText { text, etag, modified }` (`NotUtf8`, `IsAFolder`, `NotFound`; never lossy);
  `etag(&RelPath) -> Etag`; `write_atomic(p, text, expected: Option<&Etag>) -> Etag` (temp + fsync + rename, keeps
  the file mode; creates or replaces; parent must exist; `Some(etag)` mismatch → `StaleEtag { current }`, missing →
  `NotFound`); `flush_write(..)` = `write_atomic` allowed on main (quit/switch flush only); `write_new(p, text) ->
  Etag` (exclusive, `renamex_np(RENAME_EXCL)`, `Exists(p)`).
- 1.x operations: `create_note(dir, name)` / `create_note_with(dir, name, content)` (drop trailing `.md`, `/`→`-`,
  unique `" N"` suffix, empty file by default); `create_folder(parent, name)` (same uniquifying);
  `create_folder_exact(p)` (`Exists`, parent must exist); `remove_empty_dir(p)` (`NotEmpty`; a lone `.DS_Store` is
  removed); `rename(p, new_name)` (trims spaces, notes get `.md`, `/`→`-`, empty → unchanged, target exists →
  `NameTaken(target)`, case-only rename of the same file allowed); `move_to(p, dir)` (`Exists(target)`,
  `MoveIntoItself`); `trash(&[RelPath])` / `trash_items(&[RelPath]) -> Vec<Trashed { path, trashed_to }>` (all paths
  validated first, items under another listed folder skipped); `save_asset(note, bytes, ext) -> RelPath`
  (`<note dir>/assets/image-<unix>[-n].<ext>`, ext trimmed of `.`/spaces, lowercased, empty → png, non-alphanumeric →
  `InvalidName`; the markdown link is `assets/<name>`); `all_markdown_files(dir) -> Vec<RelPath>` (from the snapshot).
  Operations on the root → `RootNotAllowed`; names `""`, `.`, `..` → `InvalidName`.
- Every own operation updates the snapshot before returning and emits `TreeChanged` (content writes to an existing
  note patch the snapshot instead of rebuilding). `save_asset` emits nothing (assets are not in the tree).

## Etag / NoteText (`etag.rs`)
`Etag` = `"<mtime_ns>-<len>-<xxh3 hex>"`; `Clone + Eq + Hash + Debug + Display`, serde transparent string,
`as_str()`, `From<String>`, `content_part()`.

## TreeSnapshot / Node (`tree.rs`)
Immutable; ids are DFS pre-order. Rules = 1.1.0 `buildTree`: hidden entries (dot names, Finder hidden flag) and
`assets` folders skipped; notes = `*.md` any case; folders first, then notes, Foundation
`localizedCaseInsensitiveCompare` by full name (ties: byte order); symlinked notes only when the target is inside
the vault; symlinked folders not descended.
- `TreeSnapshot { pub generation, pub root }`: `empty(gen, name)`, `node(NodeId) -> &Node`, `find(&RelPath)`,
  `children(NodeId) -> &[NodeId]` (tree order), `notes_under(NodeId)` / `subtree(NodeId)` (DFS pre-order: each folder's
  subfolders fully, then its notes), `ancestors(NodeId)` (parent → root), `len()`, `is_empty()` (root only), `nodes()`.
- `NodeId::ROOT`, `NodeId::index()`. `NodeKind { Folder, Note }`.
- `Node { path, name /*on-disk name, NFC, notes keep .md*/, kind, depth /*Swift: root and top level 0*/, modified,
  size, direct_notes, direct_folders, recursive_notes, recursive_folders, newest_descendant /*Swift
  effectiveModified*/, parent }`, `is_folder()`, `is_note()`, `display_name()` (drops a trailing lowercase `.md`).
- `impl sage_core::sidebar_prefs::SidebarItem for &Node` → `sorted_for_sidebar(snapshot children, SidebarSort)`.

## Events (`events.rs`)
`VaultEvent::{ TreeChanged { generation, changed: Vec<RelPath> /*[root] = full rescan*/ }, NoteChangedOnDisk(RelPath)
/*external only: never for Sage's own writes*/, RootMissing /*once until the root is back*/, Git(GitEvent) }`.
Generations strictly increase per snapshot; consumers drop stale generations.

## Watcher
`kit_platform::fsevents` (`UseCFTypes|FileEvents|IgnoreSelf|NoDefer`, 0.5 s) → worker coalesces queued batches →
`NoteChangedOnDisk` for external `.md` changes (incl. deletes; hidden/`assets` paths ignored) → rebuild →
`TreeChanged`. Second layer behind `IgnoreSelf`: an own-write record per path (10 s) suppresses events while the
disk still matches what Sage wrote.

## Git (`git.rs`) — system `/usr/bin/git`, `GIT_TERMINAL_PROMPT=0`
`GitService::new(root)` (Vault creates one: `vault.git()`), `set_token_source(Option<TokenSource>)`
(`Arc<dyn Fn() -> Option<String>>`; sage-app: per-vault secret then legacy `sage.git.token`). Writes serialized.
- 1.x: `is_repository()`, `info() -> Option<GitRepoInfo>`, `connect(remote, merge_message) -> Result<(), GitError>`,
  `commit_all(message) -> Result<usize>`, `push()`, `sync(message) -> GitSyncOutcome` (types from `sage_core::git`;
  `Failed { reason: "" }` when git printed nothing → UI shows the localized generic error), `recent_commits(limit)`,
  `disconnect()`. Pure helpers: `git::authed_https_remote`, `git::parse_symref_branch`, `git::short_reason`.
- 2.0: `commit_paths(&[RelPath], message) -> Result<Option<String /*short hash*/>, GitError>` — commits ONLY those
  paths (pass both sides of a move), user's other staged/unstaged changes untouched; `None` = not a repo / nothing
  changed. Works when the vault is a sub-folder of a repository.
- Read-only history (tools `git_log/git_diff/git_show`; `GIT_OPTIONAL_LOCKS=0`, 15 s timeout): `log(Option<&RelPath>,
  limit) -> Vec<GitCommit>` (`--follow` for notes), `diff(&RelPath, rev: Option<&str>) -> String` (None: uncommitted
  vs HEAD, untracked note as a full addition; Some: rev vs working tree), `show(&RelPath, rev) -> String`
  (`<rev>:./<path>`, cannot reach outside the vault). Revisions starting with `-`, containing `:` or whitespace →
  `InvalidRev`.
- `GitError::{CommitFailed, PushFailed, ConnectConflict, NotARepository, InvalidRev, Failed, Timeout}`;
  `GitEvent::{Committed { hash, message, paths }, Synced(GitSyncOutcome), Connected, Disconnected}` (via
  `VaultEvent::Git`). Timeouts: local 30 s, read 15 s, network 120 s.

## Errors (`error.rs`)
`VaultError::{InvalidPath, OutsideVault, InvalidName, NotFound, NotAFolder, IsAFolder, NotUtf8, StaleEtag { current },
NameTaken, Exists, MoveIntoItself, NotEmpty, RootNotAllowed, RootMissing, Io { path, kind, message }}`; `Display`
English (logs / model-facing); the UI localizes by variant (sage-core `vault.error.*` drafts).

## Main-thread guard
`forbid_main_thread_io()` — sage-app calls it at startup; debug builds then panic on vault file I/O on main.

## search (W04, owner SageTools)
`sage_vault::search` — the vault search index (`ARCHITECTURE.md` §6.4). In memory, built on its own
worker thread at vault open, kept current from `VaultEvent`s (`TreeChanged` / `NoteChangedOnDisk`,
coalesced; re-reads only notes whose mtime/size changed). Queries are reads of the in-memory index (off main).
- `SearchIndex::new(&Vault)` (worker + live updates) / `build_blocking(&Vault)` (tests, eval; no live
  updates), `ready()`, `wait_ready(timeout)`, `len()`, `sync()` (diff against the current snapshot),
  `refresh(&[RelPath])` (re-read written notes now; folders refresh everything under them).
- `palette(query, &CancelToken) -> Vec<PaletteHit{path,title,folder,snippet}>` — 1.1.0 rules
  (`SearchViewModel.swift:49-82`): trim+lowercase query, plain-text substring (snippet −30/+50 chars,
  `…`) else title substring (snippet = first 80 chars), tree order, stop at `PALETTE_LIMIT` (20).
  `preview(&RelPath, chars)` = the title-hit snippet; `PALETTE_TITLE_SNIPPET` = 80.
- `recents(&stored) -> Vec<PaletteHit>` — stored `sage.search.recents` entries of this vault that still
  exist; none stored → the 6 most recently modified notes. Pure list logic in `search::recents::{push,
  remove, rename, for_vault, belongs_to, MAX_RECENTS}` (absolute note paths, ≤ 6 per vault, newest first).
- `search(&SearchQuery, &CancelToken) -> SearchPage{hits:[SearchHit{path,title,snippet,highlights,score,modified}], total, has_more, partial_match, error}`.
  `SearchQuery { text, mode: SearchMode{Fts,Regex,Title}, under, tags, date_from, date_to, offset, limit, tz_offset_secs }`
  (`SearchQuery::new(text)`). Fts: ru/en Snowball stems (`ё`→`е`), all words required (falls back to
  any word with `partial_match`), stems ≥ 3 chars also match as prefixes; ranked title (×4) >
  heading/tag (×2) > folder names (×1) > BM25 body, ties → newer, then path. Regex: case-insensitive
  over title + plain text (invalid → `error`). Date filters use the note date (below).
- `find_by_date(DateRange, under) -> Vec<DateHit{path,title,date,source,modified}>` — a note's date:
  a date in its file name or nearest dated parent folder (`YYYY-MM-DD`, `DD.MM.YYYY`, `YYYY_MM_DD`,
  `YYYYMMDD`, …) → `Filename`; else frontmatter `date`/`created` → `Frontmatter`; else mtime day in
  the range's offset → `Modified`. Newest first.
- `DateRange { from, to, offset_secs }`: `new`, `day`, `contains`, `label`, `parse(expr, now)` — dates,
  `YYYY-MM`, `YYYY`, `DD.MM`, today/вчера/позавчера, this/last week («на прошлой неделе»), this/last
  month, months in any case (`за ноябрь`, `в ноябре 2025`, `November`; no year = most recent past),
  `N days ago`/`N дней назад`, `last N days`/`за последние N дней`, this/last year.
- `tags(under) -> Vec<(tag, notes)>` (frontmatter `tags` + inline `#tags`, lowercased, most used first),
  `notes_with_tag(tag)`, `links(&RelPath) -> Links{outgoing:[LinkOut{kind,target,path?,line}], incoming:[LinkIn{from,kind,line}]}`,
  `resolve_link(from, kind, target)` (markdown: relative to the note, then vault-relative, `.md`
  optional; wiki: path or unique name, same folder first).
- Helpers: `search::frontmatter::{parse, apply_patch, yaml_value, Frontmatter, FmValue}` (YAML subset;
  patches keep untouched bytes), `search::links::{parse_links, inline_tags, inline_tag_spans, percent_decode}`,
  `search::dates::date_in_text`, `search::text::{words, stem, stems, fold}`.
- Budgets (measured, release, M5 Pro): replica 1494 notes build 24 ms; 5 000 notes / 50.4 MB build
  474 ms, search p95 16 ms, palette p95 20 ms (`cargo test -p sage-tools --release --test perf`).

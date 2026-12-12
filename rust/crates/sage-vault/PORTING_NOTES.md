# sage-vault — porting notes (VaultService, VaultWatcher, GitService of Sage 1.1.0)

## Ported 1:1
- Tree rules (`VaultService.swift:14-47`): hidden entries skipped (dot names + Finder hidden flag = `.skipsHiddenFiles`),
  folders named `assets` skipped, `*.md` case-insensitive, folders then files, `localizedCaseInsensitiveCompare`
  (Foundation `compare:options:range:locale:` with the current locale — identical by definition; checked against
  `sage_core::text::localized_case_insensitive_compare`), `depth` as Swift (root and top level 0).
- `createNote` (`:64-69`): trailing `.md` dropped (exact case, `withoutMDExtension`), `/` → `-`, unique `" N"` suffix,
  empty content by default. `createFolder` (`:102-107`) same uniquifying. `rename` (`:109-122`): `.whitespaces` trim
  (`sage_core::text::trim_ws`), empty → unchanged. `moveNote` (`:128-134`): target exists → error (also when moving
  into the same folder). `deleteNote` = `trashItem`. `saveAsset` (`:86-100`): `assets/image-<unix>[-n].<ext>`, ext
  trimmed of `.`/spaces, lowercased, empty → `png`.
- Watcher (`VaultWatcher.swift`): FSEvents `UseCFTypes|IgnoreSelf|NoDefer` (+ `FileEvents` for per-path events),
  latency 0.5 s, since-now.
- GitService: every command, argument order and fallback (`connect`, `commitAll`, `push`, `sync` with
  `--rebase --autostash`, conflict → `rebase --abort`, unrelated histories, `ensureIdentity` local-only,
  token only in the transport URL, `GIT_TERMINAL_PROMPT=0`, writes serialized like the actor, reads concurrent).
  Tests: the 7 Swift tests (`tests/git_service.rs`) + 2.0 additions.

## Differences (behaviour-neutral or required by the 2.0 contract)
- Writes are atomic everywhere (temp + fsync + rename / `RENAME_EXCL`), including `saveAsset` (Swift wrote in place) and
  note creation (no TOCTOU between `fileExists` and write). Temp files are hidden `.sage-tmp-<pid>-<n>`; a build deletes
  ones whose process is gone.
- The watcher runs on a private queue (Swift: main queue) and the vault rebuilds the tree itself (Swift: RootView
  reloaded after a 250 ms debounce). Own operations update the snapshot synchronously (Swift reloaded explicitly).
- Errors are typed (`VaultError`), not hard-coded Russian (`"Имя уже занято"`, `"Файл уже существует"`); UI copy drafts
  sent to SageCore (`vault.error.*`). `GitService.shortReason` returns `""` instead of the hard-coded `"ошибка git"`
  (UI shows its localized generic error).
- `Synced { pushed }` counts porcelain lines like Swift.
- `allMarkdownFiles` is served from the snapshot (same hidden rules as the tree; Swift's enumerator also descended into
  `assets` folders — a `.md` inside an `assets` folder is not a note in 2.0, consistent with the tree).

## Proposed fixes (need a PLAN.md §11 entry; implemented, easy to revert)
1. **Empty/`.`/`..` names rejected** (`InvalidName`). 1.1.0 `createNote("")` created a hidden `.md`; `createFolder("")`
   created `" 1"`; a rename to `..` could move the item to the parent.
2. **Case-only rename allowed** (`note.md` → `Note.md`). 1.1.0 threw "Имя уже занято" because the case-insensitive
   volume reported the target as existing (it is the same file).
3. **A folder named `x.md` is listed once** (as a folder). 1.1.0 listed it twice (as a folder and as a "file" node).
4. **Symlink sandbox** (spec 02 R8): symlinked notes pointing outside the vault, dangling links and symlinked folders
   escaping the root are not listed and every operation through them fails with `OutsideVault`. 1.1.0 listed
   symlinked `.md` files wherever they pointed. Symlinked folders were never descended (unchanged).
5. **Asset extension validated**: non-alphanumeric extensions (`p/ng`) → `InvalidName` (1.1.0 would have created a
   sub-path).

## Notes for integrators
- sage-app: call `sage_vault::forbid_main_thread_io()` at startup; `Vault::flush_write` is the only main-thread write.
- The owner's global git config signs commits with ssh (`commit.gpgsign true`); Sage's commits (1.x and 2.0) go through
  the system git and therefore sign too, like 1.1.0. The tests isolate themselves with `GIT_CONFIG_GLOBAL`.
- `Node.newest_descendant` = Swift `effectiveModified`; `impl SidebarItem for &Node` lives here (orphan rule), so
  sage-app sorts snapshot children with `sage_core::sidebar_prefs::sorted_for_sidebar`.
- WORK.md's "162 folders" of the owner's vault counts the vault root (`find -type d`); the snapshot has 161 folder
  nodes below the root + the root.

## search (W04, owner SageTools)
- 1.1.0 read every note per palette query (`SearchViewModel.swift:49-60`); 2.0 keeps an in-memory index
  (title, plain text via `sage_core::markdown::plain_text`, lowercased copy, stems) and applies the same
  matching/snippet rules, so results are identical except the ORDER of notes: 1.1.0 iterated
  `FileManager.enumerator` order (unsorted, and it included `.md` files under `assets/`); 2.0 iterates
  the snapshot's tree order (deterministic, same visibility rules as the sidebar).
- «Недавние» (`loadRecent`, 1.1.0 = the first 6 enumerated files) are real recents now (decision:
  `sage.search.recents`), falling back to the 6 most recently modified notes when nothing is stored.
- Tool search, `find_by_date`, tags and links are new (spec 02 C3).

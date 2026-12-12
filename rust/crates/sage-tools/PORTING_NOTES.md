# sage-tools porting notes

Replaces 1.1.0's `CoreKit/Sources/Domain/AITool.swift` (12 ad-hoc tools parsed from free-form JSON)
and the tool execution in `App/Sources/RealAICoordinator.swift:302-409`. The 2.0 tool set is new by
decision (spec 02 Part C, decisions 1 + 8); nothing of the 1.x protocol is kept on the wire.

## 1.x behaviour kept
- Deletion goes to the Trash after a confirmation listing the exact item (1.x `proposeDeletion`),
  now for every delete/bulk/folder op with exact paths (`PendingOp.paths`).
- Unique-name creation ("Name 2.md", 1.x `createNote`) via `create_note { unique: true }`.
- New notes/folders default to the current location (1.x "SCOPE — stay inside CURRENT LOCATION").
- Model-quirk tolerance of `AITool.parse` (keys with `?`, aliases like `folder`/`target`/`newName`,
  quoted numbers) lives in schema coercion (`schema.rs`), but unknown keys are errors with the allowed
  list (the 1.x parser silently dropped them).

## Deliberate changes (spec 02 B2 defects)
- No substring fuzzing and no silent root fallback (1.x `resolveNote`/`resolveOrCreateFolder` picked
  the first match and created missing folders implicitly): ambiguity → `Ambiguous` with candidates,
  unknown → `NotFound` with suggestions, folders created only with `create_parents: true`.
- `edit` is anchored `{old, new}` (1.x `edit_note` rewrote the whole note from model output —
  long-note tails were lost); whole-note overwrite needs `replace_all` + etag + confirmation.
- `read` pages explicitly (1.x cut at 4 000 chars silently).
- Every write is journaled before it is applied and undoable (new); `delete_notes{matching}` bulk
  deletion without confirmation (1.x) is gone.
- Listing distinguishes direct vs recursive counts and lists the cwd by default (1.x listed the tree root).

## Pending operations

The confirmation card captures resolved paths and versions, including notes in
subfolders. Approval runs against a fresh snapshot. Changes in note membership,
content or resolution invalidate the previous proposal. The regression cases in
`tests/golden.rs` cover a new shadowing path and an edited child note.

## Notes
- Chip copy (`chips.rs`) comes from `sage_core::localization` `Key::ChatStep*` (draft keys pending owner
  approval); plurals via `plural_in`. No crate-local strings remain.
- `list sort: modified` ranks folders by their newest note (max note mtime), not the directory mtime
  (copies/checkouts reset it); 1.1.0's sidebar uses `effectiveModified` incl. the dir — the sidebar
  keeps that, the tool does not.
- Journal ids are `<turn>/<n>`; a change without a turn (tests) goes to `adhoc.jsonl`. Undo checks the
  whole change against a simulated reverse replay first, so a refused undo changes nothing.

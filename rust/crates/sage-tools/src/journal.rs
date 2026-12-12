//! Undo journal (spec 02 R10): every tool write is recorded BEFORE it is applied —
//! `<dir>/<turn>.jsonl` (one JSON object per line) + content-addressed `<dir>/blobs/<hash>` with the
//! previous bytes. Undo restores bytes exactly and refuses when the file changed after the AI wrote it.
//! `<dir>` = `<AS>/<dir_name>/journal` (`ARCHITECTURE.md` §8.1); one journal per vault.

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sage_vault::{NodeKind, RelPath, Vault, VaultError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::types::{ChangeId, ChangeOp, TurnId};

/// 128-bit xxh3 of `bytes`, lowercase hex (blob names and `after` hashes).
pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:032x}", xxhash_rust::xxh3::xxh3_128(bytes))
}

/// One file-level effect of a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FileRec {
    /// Note content written; `before` = blob hash of the previous bytes (None = the note was new).
    Write { path: RelPath, before: Option<String>, after: String },
    /// Folder created.
    Mkdir { path: RelPath },
    /// Note/folder moved or renamed; `after` = content hash of a moved note.
    Move { from: RelPath, to: RelPath, folder: bool, after: Option<String> },
    /// Moved to the Trash; notes (incl. every note inside a folder) keep their bytes as blobs.
    Trash { path: RelPath, folder: bool, notes: Vec<(RelPath, String)>, folders: Vec<RelPath> },
}

impl FileRec {
    fn main_path(&self) -> &RelPath {
        match self {
            FileRec::Write { path, .. } | FileRec::Mkdir { path } | FileRec::Trash { path, .. } => path,
            FileRec::Move { to, .. } => to,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecordMeta {
    pub session: Option<String>,
    pub turn: Option<TurnId>,
    pub call_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UndoError {
    /// Unknown change / turn (pruned or never journaled).
    NotFound,
    /// The file changed after the AI's write — undo would lose that edit.
    ModifiedSince { path: RelPath },
    /// Restoring would overwrite something that now exists at the old location.
    Conflict { path: RelPath },
    AlreadyUndone,
    Io(String),
}

impl fmt::Display for UndoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UndoError::NotFound => f.write_str("nothing to undo (change not found in the journal)"),
            UndoError::ModifiedSince { path } => write!(f, "`{path}` was changed after this edit; undo refused"),
            UndoError::Conflict { path } => write!(f, "`{path}` already exists; undo refused"),
            UndoError::AlreadyUndone => f.write_str("already undone"),
            UndoError::Io(m) => write!(f, "undo failed: {m}"),
        }
    }
}

impl std::error::Error for UndoError {}

impl From<VaultError> for UndoError {
    fn from(e: VaultError) -> Self {
        UndoError::Io(e.to_string())
    }
}

impl From<io::Error> for UndoError {
    fn from(e: io::Error) -> Self {
        UndoError::Io(e.to_string())
    }
}

struct Inner {
    dir: PathBuf,
    vault: Vault,
    lock: Mutex<()>,
}

/// The undo journal of one vault. Cheap to clone; thread-safe.
#[derive(Clone)]
pub struct Journal {
    inner: Arc<Inner>,
}

impl fmt::Debug for Journal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Journal").field("dir", &self.inner.dir).finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Begin {
    v: u32,
    change: ChangeId,
    ts: u64,
    session: Option<String>,
    turn: Option<TurnId>,
    call_id: String,
    vault: String,
    op: ChangeOp,
    files: Vec<FileRec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Pending,
    Committed,
    Partial,
    Aborted,
    Undone,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn file_stem_for(turn: Option<&TurnId>) -> String {
    match turn {
        Some(t) => t.0.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect(),
        None => "adhoc".into(),
    }
}

impl Journal {
    /// Opens (creates) the journal directory for `vault`.
    pub fn open(dir: &Path, vault: Vault) -> io::Result<Journal> {
        fs::create_dir_all(dir.join("blobs"))?;
        Ok(Journal { inner: Arc::new(Inner { dir: dir.to_path_buf(), vault, lock: Mutex::new(()) }) })
    }

    pub fn dir(&self) -> &Path {
        &self.inner.dir
    }

    pub fn vault(&self) -> &Vault {
        &self.inner.vault
    }

    fn turn_file(&self, stem: &str) -> PathBuf {
        self.inner.dir.join(format!("{stem}.jsonl"))
    }

    /// Stores `bytes` as a blob (idempotent) and returns its hash.
    pub(crate) fn put_blob(&self, bytes: &[u8]) -> io::Result<String> {
        let h = content_hash(bytes);
        let path = self.inner.dir.join("blobs").join(&h);
        if !path.exists() {
            let tmp = self.inner.dir.join("blobs").join(format!(".{h}.{}.tmp", std::process::id()));
            {
                let mut f = File::create(&tmp)?;
                f.write_all(bytes)?;
                f.sync_all()?;
            }
            fs::rename(&tmp, &path)?;
        }
        Ok(h)
    }

    fn blob(&self, h: &str) -> io::Result<Vec<u8>> {
        fs::read(self.inner.dir.join("blobs").join(h))
    }

    fn append(&self, stem: &str, v: &Value) -> io::Result<()> {
        let mut f = OpenOptions::new().create(true).append(true).open(self.turn_file(stem))?;
        let mut line = v.to_string();
        line.push('\n');
        f.write_all(line.as_bytes())?;
        f.sync_data()
    }

    /// Records a change before it is applied (blobs must already be stored). Returns its id.
    pub(crate) fn begin(&self, meta: &RecordMeta, op: ChangeOp, files: Vec<FileRec>) -> io::Result<ChangeId> {
        let _g = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
        let stem = file_stem_for(meta.turn.as_ref());
        let n = self.read_lines(&stem).iter().filter(|l| l.get("files").is_some()).count() + 1;
        let id = ChangeId(format!("{stem}/{n:04}"));
        let rec = Begin {
            v: 1,
            change: id.clone(),
            ts: now_ms(),
            session: meta.session.clone(),
            turn: meta.turn.clone(),
            call_id: meta.call_id.clone(),
            vault: self.inner.vault.root().to_string_lossy().to_string(),
            op,
            files,
        };
        self.append(&stem, &serde_json::to_value(&rec).map_err(io::Error::other)?)?;
        Ok(id)
    }

    /// Marks a change applied (`Ok`), not applied (`Err(_, false)`) or partly applied (`Err(_, true)`).
    pub(crate) fn finish(&self, id: &ChangeId, result: Result<(), (String, bool)>) {
        let _g = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
        let stem = id.0.split('/').next().unwrap_or("adhoc").to_string();
        let v = match result {
            Ok(()) => json!({"change": id, "state": "committed", "ts": now_ms()}),
            Err((e, true)) => json!({"change": id, "state": "partial", "error": e, "ts": now_ms()}),
            Err((e, false)) => json!({"change": id, "state": "aborted", "error": e, "ts": now_ms()}),
        };
        let _ = self.append(&stem, &v);
    }

    fn read_lines(&self, stem: &str) -> Vec<Value> {
        let Ok(f) = File::open(self.turn_file(stem)) else { return Vec::new() };
        BufReader::new(f).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str(&l).ok()).collect()
    }

    /// Changes of a turn file with their current state, in record order.
    fn changes_in(&self, stem: &str) -> Vec<(Begin, State)> {
        let mut out: Vec<(Begin, State)> = Vec::new();
        for l in self.read_lines(stem) {
            if l.get("files").is_some() {
                if let Ok(b) = serde_json::from_value::<Begin>(l) {
                    out.push((b, State::Pending));
                }
            } else if let (Some(c), Some(s)) = (l["change"].as_str(), l["state"].as_str())
                && let Some(e) = out.iter_mut().find(|(b, _)| b.change.0 == c) {
                    e.1 = match s {
                        "committed" => State::Committed,
                        "partial" => State::Partial,
                        "aborted" => State::Aborted,
                        "undone" => State::Undone,
                        _ => e.1,
                    };
                }
        }
        out
    }

    /// Ids of a turn's changes that can still be undone (applied, not undone), in order.
    pub fn changes(&self, turn: &TurnId) -> Vec<ChangeId> {
        self.changes_in(&file_stem_for(Some(turn)))
            .into_iter()
            .filter(|(_, s)| matches!(s, State::Committed | State::Partial | State::Pending))
            .map(|(b, _)| b.change)
            .collect()
    }

    /// Reverts one change (all its files, in reverse order). Refused with
    /// [`UndoError::ModifiedSince`] when a file changed after the AI wrote it.
    pub fn undo_change(&self, id: &ChangeId) -> Result<(), UndoError> {
        let _g = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
        let stem = id.0.split('/').next().unwrap_or("adhoc").to_string();
        let changes = self.changes_in(&stem);
        let (b, state) = changes.iter().find(|(b, _)| b.change == *id).ok_or(UndoError::NotFound)?;
        self.undo_one(b, *state)?;
        let _ = self.append(&stem, &json!({"change": id, "state": "undone", "ts": now_ms()}));
        Ok(())
    }

    /// Reverts every change of a turn, newest first. Returns the restored paths. Stops at the
    /// first change that cannot be undone (earlier ones stay undone and are marked so).
    pub fn undo_turn(&self, turn: &TurnId) -> Result<Vec<RelPath>, UndoError> {
        let _g = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
        let stem = file_stem_for(Some(turn));
        let changes = self.changes_in(&stem);
        if changes.is_empty() {
            return Err(UndoError::NotFound);
        }
        let mut restored = Vec::new();
        for (b, state) in changes.iter().rev() {
            if matches!(state, State::Aborted | State::Undone) {
                continue;
            }
            self.undo_one(b, *state)?;
            let _ = self.append(&stem, &json!({"change": b.change, "state": "undone", "ts": now_ms()}));
            for f in &b.files {
                let p = match f {
                    FileRec::Move { from, .. } => from.clone(),
                    other => other.main_path().clone(),
                };
                if !restored.contains(&p) {
                    restored.push(p);
                }
            }
        }
        Ok(restored)
    }

    fn undo_one(&self, b: &Begin, state: State) -> Result<(), UndoError> {
        match state {
            State::Undone => return Err(UndoError::AlreadyUndone),
            State::Aborted => return Err(UndoError::NotFound),
            _ => {}
        }
        if b.vault != self.inner.vault.root().to_string_lossy() {
            return Err(UndoError::NotFound);
        }
        // Check every file first (simulating the reverse steps) so a refused undo changes nothing.
        self.check_all(&b.files)?;
        for f in b.files.iter().rev() {
            self.revert(f)?;
        }
        Ok(())
    }

    fn current_hash(&self, p: &RelPath) -> Option<String> {
        self.inner.vault.read(p).ok().map(|n| content_hash(n.text.as_bytes()))
    }

    fn exists(&self, p: &RelPath) -> bool {
        self.inner.vault.abs(p).map(|a| a.exists()).unwrap_or(false)
    }

    /// Walks the files in reverse, simulating each revert, and verifies that every file is still in
    /// the state the AI left it in.
    fn check_all(&self, files: &[FileRec]) -> Result<(), UndoError> {
        let mut hashes: HashMap<RelPath, Option<String>> = HashMap::new();
        let mut present: HashMap<RelPath, bool> = HashMap::new();
        let hash_of = |h: &HashMap<RelPath, Option<String>>, p: &RelPath| h.get(p).cloned().unwrap_or_else(|| self.current_hash(p));
        let exists_of = |e: &HashMap<RelPath, bool>, p: &RelPath| e.get(p).copied().unwrap_or_else(|| self.exists(p));
        for f in files.iter().rev() {
            match f {
                FileRec::Write { path, before, after } => {
                    let h = hash_of(&hashes, path);
                    if h.as_ref() != Some(after) && h != *before {
                        return Err(UndoError::ModifiedSince { path: path.clone() });
                    }
                    hashes.insert(path.clone(), before.clone());
                    present.insert(path.clone(), before.is_some());
                }
                FileRec::Mkdir { path } => {
                    let snap = self.inner.vault.snapshot();
                    if let Some(id) = snap.find(path) {
                        for c in snap.children(id) {
                            let child = &snap.node(*c).path;
                            if exists_of(&present, child) {
                                return Err(UndoError::ModifiedSince { path: path.clone() });
                            }
                        }
                    }
                    present.insert(path.clone(), false);
                }
                FileRec::Move { from, to, folder, after } => {
                    let (from_there, to_there) = (exists_of(&present, from), exists_of(&present, to));
                    if from_there && !to_there {
                        continue; // already back
                    }
                    if !to_there {
                        return Err(UndoError::ModifiedSince { path: to.clone() });
                    }
                    if from_there && !same_file_ci(from, to) {
                        return Err(UndoError::Conflict { path: from.clone() });
                    }
                    if !folder {
                        let h = hash_of(&hashes, to);
                        if after.is_some() && h != *after {
                            return Err(UndoError::ModifiedSince { path: to.clone() });
                        }
                        hashes.insert(from.clone(), h);
                        hashes.insert(to.clone(), None);
                    }
                    present.insert(to.clone(), false);
                    present.insert(from.clone(), true);
                }
                FileRec::Trash { path, .. } => {
                    if exists_of(&present, path) {
                        return Err(UndoError::Conflict { path: path.clone() });
                    }
                    present.insert(path.clone(), true);
                }
            }
        }
        Ok(())
    }

    fn revert(&self, f: &FileRec) -> Result<(), UndoError> {
        let vault = &self.inner.vault;
        match f {
            FileRec::Write { path, before, after } => {
                let cur = vault.read(path).ok();
                match (before, cur) {
                    (None, Some(c)) if content_hash(c.text.as_bytes()) == *after => {
                        vault.trash_items(std::slice::from_ref(path))?;
                    }
                    (Some(b), Some(c)) if content_hash(c.text.as_bytes()) == *after => {
                        let bytes = self.blob(b)?;
                        let text = String::from_utf8(bytes).map_err(|e| UndoError::Io(e.to_string()))?;
                        vault.write_atomic(path, &text, Some(&c.etag))?;
                    }
                    _ => {} // already in the "before" state (checked)
                }
            }
            FileRec::Mkdir { path } => {
                if self.exists(path) {
                    vault.remove_empty_dir(path).map_err(|e| match e {
                        VaultError::NotEmpty(p) => UndoError::ModifiedSince { path: p },
                        other => other.into(),
                    })?;
                }
            }
            FileRec::Move { from, to, .. } => {
                if self.exists(from) && !self.exists(to) {
                    return Ok(());
                }
                let from_dir = from.parent().unwrap_or_else(RelPath::root);
                let mut cur = to.clone();
                if to.parent().unwrap_or_else(RelPath::root) != from_dir {
                    cur = vault.move_to(&cur, &from_dir)?;
                }
                if cur.name() != from.name() {
                    vault.rename(&cur, from.name())?;
                }
            }
            FileRec::Trash { path, folder, notes, folders } => {
                let mut dirs: Vec<RelPath> = folders.clone();
                if *folder {
                    dirs.insert(0, path.clone());
                }
                for n in notes {
                    if let Some(p) = n.0.parent() {
                        dirs.push(p);
                    }
                }
                dirs.sort();
                dirs.dedup();
                for d in dirs {
                    self.ensure_dir(&d)?;
                }
                for (p, h) in notes {
                    let text = String::from_utf8(self.blob(h)?).map_err(|e| UndoError::Io(e.to_string()))?;
                    match vault.write_new(p, &text) {
                        Ok(_) => {}
                        Err(VaultError::Exists(p)) => return Err(UndoError::Conflict { path: p }),
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        Ok(())
    }

    fn ensure_dir(&self, d: &RelPath) -> Result<(), UndoError> {
        if d.is_root() || self.exists(d) {
            return Ok(());
        }
        if let Some(p) = d.parent() {
            self.ensure_dir(&p)?;
        }
        match self.inner.vault.create_folder_exact(d) {
            Ok(()) | Err(VaultError::Exists(_)) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Deletes turn files older than `keep_days` and blobs no remaining record references.
    pub fn prune(&self, keep_days: u32) {
        let _g = self.inner.lock.lock().unwrap_or_else(|e| e.into_inner());
        let cutoff = SystemTime::now() - Duration::from_secs(u64::from(keep_days) * 86_400);
        let Ok(entries) = fs::read_dir(&self.inner.dir) else { return };
        let mut keep_blobs = std::collections::HashSet::new();
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("jsonl") {
                continue;
            }
            let old = e.metadata().and_then(|m| m.modified()).map(|m| m < cutoff).unwrap_or(false);
            if old {
                let _ = fs::remove_file(&p);
                continue;
            }
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
            for (b, _) in self.changes_in(&stem) {
                for f in b.files {
                    match f {
                        FileRec::Write { before: Some(h), .. } => {
                            keep_blobs.insert(h);
                        }
                        FileRec::Trash { notes, .. } => keep_blobs.extend(notes.into_iter().map(|n| n.1)),
                        _ => {}
                    }
                }
            }
        }
        let grace = SystemTime::now() - Duration::from_secs(3600);
        if let Ok(blobs) = fs::read_dir(self.inner.dir.join("blobs")) {
            for e in blobs.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                let young = e.metadata().and_then(|m| m.modified()).map(|m| m > grace).unwrap_or(true);
                if !keep_blobs.contains(&name) && !young {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }
}

/// A case-only rename (`a.md` → `A.md`) points at the same file on case-insensitive APFS.
fn same_file_ci(a: &RelPath, b: &RelPath) -> bool {
    a != b && a.as_str().to_lowercase() == b.as_str().to_lowercase()
}

/// Every note (with content hash) and folder under `folder` (for trash records).
pub(crate) fn folder_contents(vault: &Vault, folder: &RelPath) -> (Vec<(RelPath, String)>, Vec<RelPath>) {
    let snap = vault.snapshot();
    let Some(id) = snap.find(folder) else { return (Vec::new(), Vec::new()) };
    let mut notes = Vec::new();
    let mut folders = Vec::new();
    for n in snap.subtree(id) {
        if n.path == *folder {
            continue;
        }
        match n.kind {
            NodeKind::Note => notes.push((n.path.clone(), String::new())),
            NodeKind::Folder => folders.push(n.path.clone()),
        }
    }
    (notes, folders)
}

//! `Vault`: sandboxed file operations + live tree snapshot + watcher (VaultService.swift, VaultWatcher.swift).
//!
//! Every method that touches the disk is blocking and must run off the main thread (debug-asserted once
//! the app calls [`crate::forbid_main_thread_io`]); [`Vault::flush_write`] is the one exception.

use std::collections::{BTreeSet, HashMap};
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kit_platform::fsevents::{FsEvent, Watcher};
use kit_platform::log::Logger;

use crate::atomic;
use crate::etag::{Etag, NoteText, system_time_ns};
use crate::events::{Listener, Subscribers, Subscription, VaultEvent};
use crate::git::GitService;
use crate::main_io;
use crate::relpath::{RelPath, nfc};
use crate::trash::trash_item;
use crate::tree::{self, TreeSnapshot};
use crate::VaultError;

/// FSEvents latency (VaultWatcher.swift:29).
pub const WATCH_LATENCY: Duration = Duration::from_millis(500);
/// How long an own write masks watcher events for the same path (when the disk still matches it).
const OWN_WRITE_TTL: Duration = Duration::from_secs(10);

/// Where deletions go.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TrashPolicy {
    /// The user's Trash (`NSFileManager trashItem`, 1.x).
    #[default]
    System,
    /// Moved into this folder (outside the vault) with unique names — headless eval/tests never touch ~/.Trash.
    Dir(PathBuf),
}

#[derive(Clone, Debug)]
pub struct VaultOptions {
    /// Start the FSEvents watcher (external changes → events + rebuilds).
    pub watch: bool,
    pub trash: TrashPolicy,
}

impl Default for VaultOptions {
    fn default() -> Self {
        VaultOptions { watch: true, trash: TrashPolicy::System }
    }
}

/// One deleted item and where it went (for undo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trashed {
    pub path: RelPath,
    pub trashed_to: PathBuf,
}

enum Msg {
    Initial,
    Fs(Vec<FsEvent>),
}

/// `(mtime_ns, len)` of a file as Sage left it; `None` = Sage removed/moved it away.
type DiskState = Option<(i128, u64)>;

struct Inner {
    root: PathBuf,
    opened_as: PathBuf,
    options: VaultOptions,
    snapshot: RwLock<Arc<TreeSnapshot>>,
    generation: AtomicU64,
    build_lock: Mutex<()>,
    subscribers: Arc<Subscribers>,
    own_writes: Mutex<HashMap<RelPath, (Instant, DiskState)>>,
    git: GitService,
    ready: (Mutex<bool>, Condvar),
    root_missing: AtomicBool,
    tx: Mutex<Option<Sender<Msg>>>,
    watcher: Mutex<Option<Watcher>>,
}

/// Cheap handle (`Arc`); clones share the snapshot, watcher and subscribers. Dropping the last clone
/// stops the watcher and the worker.
#[derive(Clone)]
pub struct Vault {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault").field("root", &self.inner.root).finish_non_exhaustive()
    }
}

fn log() -> Logger {
    Logger::new("vault")
}

fn disk_state(abs: &Path) -> DiskState {
    fs::metadata(abs).ok().map(|m| (m.modified().map_or(0, system_time_ns), m.len()))
}

fn check_name(name: &str) -> Result<(), VaultError> {
    if name.is_empty() || name == "." || name == ".." || name.contains('\0') {
        return Err(VaultError::InvalidName(name.to_owned()));
    }
    Ok(())
}

fn rename_excl(from: &Path, to: &Path) -> io::Result<()> {
    let f = CString::new(from.as_os_str().as_bytes())?;
    let t = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: valid NUL-terminated paths.
    if unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

impl Vault {
    /// Opens `root` with default options (watcher on, system Trash). Canonicalises the root, starts the
    /// watcher and the initial build on a worker; `snapshot()` is a root-only placeholder (generation 0)
    /// until `TreeChanged` / [`Vault::wait_ready`].
    pub fn open(root: &Path) -> Result<Vault, VaultError> {
        Vault::open_with(root, VaultOptions::default())
    }

    pub fn open_with(root: &Path, options: VaultOptions) -> Result<Vault, VaultError> {
        let canon = fs::canonicalize(root).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => VaultError::RootMissing,
            _ => VaultError::io(None, e),
        })?;
        if !canon.is_dir() {
            return Err(VaultError::NotAFolder(RelPath::root()));
        }
        let root_name = canon.file_name().and_then(|n| n.to_str()).map(nfc).unwrap_or_default();
        let subscribers: Arc<Subscribers> = Arc::default();
        let (tx, rx) = mpsc::channel();
        let inner = Arc::new(Inner {
            git: GitService::with_subscribers(&canon, subscribers.clone()),
            root: canon,
            opened_as: root.to_path_buf(),
            options,
            snapshot: RwLock::new(Arc::new(TreeSnapshot::empty(0, &root_name))),
            generation: AtomicU64::new(0),
            build_lock: Mutex::new(()),
            subscribers,
            own_writes: Mutex::new(HashMap::new()),
            ready: (Mutex::new(false), Condvar::new()),
            root_missing: AtomicBool::new(false),
            tx: Mutex::new(Some(tx.clone())),
            watcher: Mutex::new(None),
        });
        if inner.options.watch {
            let wtx = tx.clone();
            match Watcher::start(&inner.root, WATCH_LATENCY, move |evs| {
                let _ = wtx.send(Msg::Fs(evs));
            }) {
                Ok(w) => *inner.watcher.lock().unwrap_or_else(|e| e.into_inner()) = Some(w),
                Err(e) => log().error(&format!("vault watcher failed to start: {e}")),
            }
        }
        let weak = Arc::downgrade(&inner);
        std::thread::Builder::new()
            .name("sage-vault".into())
            .spawn(move || worker(weak, rx))
            .map_err(|e| VaultError::io(None, e))?;
        let _ = tx.send(Msg::Initial);
        Ok(Vault { inner })
    }

    /// Canonical root (symlinks resolved, e.g. `/private/var/…` for `/var/…`).
    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn options(&self) -> &VaultOptions {
        &self.inner.options
    }

    /// Current snapshot (an `Arc` clone under a read lock — safe and cheap on main).
    pub fn snapshot(&self) -> Arc<TreeSnapshot> {
        self.inner.snapshot.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Blocks until the initial build finished (generation ≥ 1). Call off main.
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        let (m, cv) = &self.inner.ready;
        let g = m.lock().unwrap_or_else(|e| e.into_inner());
        let (g, _) = cv.wait_timeout_while(g, timeout, |r| !*r).unwrap_or_else(|e| e.into_inner());
        *g
    }

    /// Synchronous full rebuild (blocking; off main). Emits `TreeChanged { changed: [root] }`.
    pub fn refresh(&self) -> Arc<TreeSnapshot> {
        main_io::check("refresh");
        self.inner.rebuild(vec![RelPath::root()])
    }

    pub fn subscribe(&self, f: Listener) -> Subscription {
        self.inner.subscribers.add(f)
    }

    pub fn git(&self) -> &GitService {
        &self.inner.git
    }

    // MARK: - sandbox

    /// Absolute path for `p`, following symlinks only while they stay inside the root (dangling or
    /// escaping links → `OutsideVault`). Missing tail segments are appended as is (for creation).
    pub fn abs(&self, p: &RelPath) -> Result<PathBuf, VaultError> {
        let root = &self.inner.root;
        let segs: Vec<&str> = p.segments().collect();
        let mut cur = root.clone();
        for (i, seg) in segs.iter().enumerate() {
            let cand = cur.join(seg);
            match fs::symlink_metadata(&cand) {
                Ok(m) if m.file_type().is_symlink() => match fs::canonicalize(&cand) {
                    Ok(t) if t.starts_with(root) => cur = t,
                    _ => return Err(VaultError::OutsideVault),
                },
                Ok(_) => cur = cand,
                Err(_) => {
                    cur = cand;
                    for rest in &segs[i + 1..] {
                        cur.push(rest);
                    }
                    return Ok(cur);
                }
            }
        }
        Ok(cur)
    }

    /// The entry itself (a symlink stays a symlink): parent resolved through [`Vault::abs`] + last name.
    fn abs_entry(&self, p: &RelPath) -> Result<PathBuf, VaultError> {
        match p.parent() {
            None => Ok(self.inner.root.clone()),
            Some(parent) => Ok(self.abs(&parent)?.join(p.name())),
        }
    }

    /// Vault-relative path of an absolute path inside the vault (either root spelling, or after
    /// resolving symlinks); `None` outside.
    pub fn rel(&self, abs: &Path) -> Option<RelPath> {
        fn strip(abs: &Path, base: &Path) -> Option<RelPath> {
            let rest = abs.strip_prefix(base).ok()?;
            let mut parts = Vec::new();
            for c in rest.components() {
                match c {
                    Component::Normal(s) => parts.push(s.to_str()?),
                    Component::CurDir => {}
                    _ => return None,
                }
            }
            RelPath::new(&parts.join("/")).ok()
        }
        if let Some(r) = strip(abs, &self.inner.root).or_else(|| strip(abs, &self.inner.opened_as)) {
            return Some(r);
        }
        let canon = match fs::canonicalize(abs) {
            Ok(c) => c,
            // Not created yet: resolve the parent, keep the name.
            Err(_) => fs::canonicalize(abs.parent()?).ok()?.join(abs.file_name()?),
        };
        strip(&canon, &self.inner.root)
    }

    // MARK: - read / write

    pub fn read(&self, p: &RelPath) -> Result<NoteText, VaultError> {
        main_io::check("read");
        let abs = self.abs(p)?;
        let meta = fs::metadata(&abs).map_err(|e| VaultError::from_io(p, e))?;
        if meta.is_dir() {
            return Err(VaultError::IsAFolder(p.clone()));
        }
        let bytes = fs::read(&abs).map_err(|e| VaultError::from_io(p, e))?;
        let meta = fs::metadata(&abs).unwrap_or(meta);
        let etag = Etag::compute(&meta, &bytes);
        let modified = meta.modified().unwrap_or(UNIX_EPOCH);
        let text = String::from_utf8(bytes).map_err(|_| VaultError::NotUtf8(p.clone()))?;
        Ok(NoteText { text, etag, modified })
    }

    /// Current etag without decoding (StaleEtag checks, undo journal).
    pub fn etag(&self, p: &RelPath) -> Result<Etag, VaultError> {
        main_io::check("etag");
        let abs = self.abs(p)?;
        let bytes = fs::read(&abs).map_err(|e| VaultError::from_io(p, e))?;
        let meta = fs::metadata(&abs).map_err(|e| VaultError::from_io(p, e))?;
        Ok(Etag::compute(&meta, &bytes))
    }

    /// Atomic replace-or-create (temp + fsync + rename). `expected = Some(etag)`: fails with
    /// `StaleEtag { current }` when the file changed since that read (`NotFound` when it's gone).
    /// The parent folder must exist.
    pub fn write_atomic(&self, p: &RelPath, text: &str, expected: Option<&Etag>) -> Result<Etag, VaultError> {
        main_io::check("write_atomic");
        self.write_impl(p, text, expected)
    }

    /// `write_atomic` allowed on the main thread — only for `EditorSession::flush_save` (switch/quit).
    pub fn flush_write(&self, p: &RelPath, text: &str, expected: Option<&Etag>) -> Result<Etag, VaultError> {
        main_io::allow(|| self.write_impl(p, text, expected))
    }

    fn require_parent_dir(&self, p: &RelPath, abs: &Path) -> Result<(), VaultError> {
        let parent_rel = p.parent().unwrap_or_default();
        match abs.parent().map(fs::metadata) {
            Some(Ok(m)) if m.is_dir() => Ok(()),
            Some(Ok(_)) => Err(VaultError::NotAFolder(parent_rel)),
            _ => Err(VaultError::NotFound(parent_rel)),
        }
    }

    fn write_impl(&self, p: &RelPath, text: &str, expected: Option<&Etag>) -> Result<Etag, VaultError> {
        if p.is_root() {
            return Err(VaultError::RootNotAllowed);
        }
        let abs = self.abs(p)?;
        if let Some(exp) = expected {
            let current = self.etag(p)?;
            if &current != exp {
                return Err(VaultError::StaleEtag { current });
            }
        }
        self.require_parent_dir(p, &abs)?;
        let existed = match fs::metadata(&abs) {
            Ok(m) if m.is_dir() => return Err(VaultError::IsAFolder(p.clone())),
            Ok(_) => true,
            Err(_) => false,
        };
        let meta = atomic::write_atomic(&abs, text.as_bytes()).map_err(|e| VaultError::from_io(p, e))?;
        self.inner.record_own(p, Some((meta.modified().map_or(0, system_time_ns), meta.len())));
        let etag = Etag::compute(&meta, text.as_bytes());
        if existed {
            self.inner.patch_or_rebuild(p, meta.modified().unwrap_or(UNIX_EPOCH), meta.len());
        } else {
            self.inner.rebuild(vec![p.clone()]);
        }
        Ok(etag)
    }

    /// Creates exactly `p`; `Exists(p)` when anything is there (atomic, `RENAME_EXCL`). Parent must exist.
    pub fn write_new(&self, p: &RelPath, text: &str) -> Result<Etag, VaultError> {
        main_io::check("write_new");
        if p.is_root() {
            return Err(VaultError::RootNotAllowed);
        }
        let abs = self.abs(p)?;
        self.require_parent_dir(p, &abs)?;
        let meta = atomic::write_new(&abs, text.as_bytes()).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => VaultError::Exists(p.clone()),
            _ => VaultError::from_io(p, e),
        })?;
        self.inner.record_own(p, Some((meta.modified().map_or(0, system_time_ns), meta.len())));
        self.inner.rebuild(vec![p.clone()]);
        Ok(Etag::compute(&meta, text.as_bytes()))
    }

    // MARK: - 1.x operations

    fn require_dir(&self, dir: &RelPath) -> Result<PathBuf, VaultError> {
        let abs = self.abs(dir)?;
        match fs::metadata(&abs) {
            Ok(m) if m.is_dir() => Ok(abs),
            Ok(_) => Err(VaultError::NotAFolder(dir.clone())),
            Err(_) => Err(VaultError::NotFound(dir.clone())),
        }
    }

    /// Empty note `<name>.md` in `dir` (1.x: drop a trailing `.md`, `/` → `-`, unique " N" suffix).
    pub fn create_note(&self, dir: &RelPath, name: &str) -> Result<RelPath, VaultError> {
        self.create_note_with(dir, name, "")
    }

    /// [`Vault::create_note`] with initial content (VaultService.swift:64-69).
    pub fn create_note_with(&self, dir: &RelPath, name: &str, content: &str) -> Result<RelPath, VaultError> {
        main_io::check("create_note");
        let dir_abs = self.require_dir(dir)?;
        let base = nfc(&name.strip_suffix(".md").unwrap_or(name).replace('/', "-"));
        check_name(&base)?;
        let mut counter = 0u32;
        loop {
            let file = if counter == 0 { format!("{base}.md") } else { format!("{base} {counter}.md") };
            let rel = dir.join_rel(&RelPath::new(&file)?);
            match atomic::write_new(&dir_abs.join(&file), content.as_bytes()) {
                Ok(meta) => {
                    self.inner.record_own(&rel, Some((meta.modified().map_or(0, system_time_ns), meta.len())));
                    self.inner.rebuild(vec![rel.clone()]);
                    return Ok(rel);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => counter += 1,
                Err(e) => return Err(VaultError::from_io(&rel, e)),
            }
        }
    }

    /// Folder `name` in `parent` (`/` → `-`, unique " N" suffix). VaultService.swift:102-107.
    pub fn create_folder(&self, parent: &RelPath, name: &str) -> Result<RelPath, VaultError> {
        main_io::check("create_folder");
        let parent_abs = self.require_dir(parent)?;
        let base = nfc(&name.replace('/', "-"));
        check_name(&base)?;
        let mut counter = 0u32;
        loop {
            let n = if counter == 0 { base.clone() } else { format!("{base} {counter}") };
            let rel = parent.join_rel(&RelPath::new(&n)?);
            match fs::create_dir(parent_abs.join(&n)) {
                Ok(()) => {
                    self.inner.record_own(&rel, disk_state(&parent_abs.join(&n)));
                    self.inner.rebuild(vec![rel.clone()]);
                    return Ok(rel);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => counter += 1,
                Err(e) => return Err(VaultError::from_io(&rel, e)),
            }
        }
    }

    /// Creates exactly `p` (no uniquifying, no parents). `Exists(p)` when present.
    pub fn create_folder_exact(&self, p: &RelPath) -> Result<(), VaultError> {
        main_io::check("create_folder_exact");
        if p.is_root() {
            return Err(VaultError::RootNotAllowed);
        }
        let abs = self.abs(p)?;
        self.require_parent_dir(p, &abs)?;
        fs::create_dir(&abs).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => VaultError::Exists(p.clone()),
            _ => VaultError::from_io(p, e),
        })?;
        self.inner.record_own(p, disk_state(&abs));
        self.inner.rebuild(vec![p.clone()]);
        Ok(())
    }

    /// Removes an empty folder (undo of a folder creation). A lone `.DS_Store` doesn't count.
    pub fn remove_empty_dir(&self, p: &RelPath) -> Result<(), VaultError> {
        main_io::check("remove_empty_dir");
        if p.is_root() {
            return Err(VaultError::RootNotAllowed);
        }
        let abs = self.abs_entry(p)?;
        let entries: Vec<_> = fs::read_dir(&abs)
            .map_err(|e| VaultError::from_io(p, e))?
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        if entries.iter().any(|n| n != ".DS_Store") {
            return Err(VaultError::NotEmpty(p.clone()));
        }
        if !entries.is_empty() {
            let _ = fs::remove_file(abs.join(".DS_Store"));
        }
        fs::remove_dir(&abs).map_err(|e| match e.raw_os_error() {
            Some(libc::ENOTEMPTY) => VaultError::NotEmpty(p.clone()),
            _ => VaultError::from_io(p, e),
        })?;
        self.inner.record_own(p, None);
        self.inner.rebuild(vec![p.clone()]);
        Ok(())
    }

    /// Rename in place (VaultService.swift:109-122): trims spaces, notes keep/get `.md`, `/` → `-`;
    /// empty → unchanged; an existing target → `NameTaken` (a case-only rename of the same file is allowed).
    pub fn rename(&self, p: &RelPath, new_name: &str) -> Result<RelPath, VaultError> {
        main_io::check("rename");
        if p.is_root() {
            return Err(VaultError::RootNotAllowed);
        }
        let src = self.abs_entry(p)?;
        let src_meta = fs::symlink_metadata(&src).map_err(|e| VaultError::from_io(p, e))?;
        let is_dir = src_meta.is_dir();
        let mut base = sage_core::text::trim_ws(new_name);
        if !is_dir {
            base = base.strip_suffix(".md").unwrap_or(base);
        }
        let safe = nfc(&base.replace('/', "-"));
        if safe.is_empty() {
            return Ok(p.clone());
        }
        check_name(&safe)?;
        let target_name = if is_dir { safe } else { format!("{safe}.md") };
        let parent = p.parent().unwrap_or_default();
        let target_rel = parent.join_rel(&RelPath::new(&target_name)?);
        if target_rel == *p {
            return Ok(p.clone());
        }
        let dst = src.with_file_name(&target_name);
        match fs::symlink_metadata(&dst) {
            Ok(m) if same_file(&m, &src_meta) => fs::rename(&src, &dst).map_err(|e| VaultError::from_io(p, e))?,
            Ok(_) => return Err(VaultError::NameTaken(target_rel)),
            Err(_) => rename_excl(&src, &dst).map_err(|e| match e.kind() {
                io::ErrorKind::AlreadyExists => VaultError::NameTaken(target_rel.clone()),
                _ => VaultError::from_io(p, e),
            })?,
        }
        self.inner.record_own(p, None);
        self.inner.record_own(&target_rel, disk_state(&dst));
        self.inner.rebuild(vec![p.clone(), target_rel.clone()]);
        Ok(target_rel)
    }

    /// Move into `dir` keeping the name (VaultService.swift:128-134); target exists → `Exists`.
    pub fn move_to(&self, p: &RelPath, dir: &RelPath) -> Result<RelPath, VaultError> {
        main_io::check("move_to");
        if p.is_root() {
            return Err(VaultError::RootNotAllowed);
        }
        if dir.starts_with(p) {
            return Err(VaultError::MoveIntoItself(p.clone()));
        }
        let src = self.abs_entry(p)?;
        fs::symlink_metadata(&src).map_err(|e| VaultError::from_io(p, e))?;
        let dst_dir = self.require_dir(dir)?;
        let target_rel = dir.join_rel(&RelPath::new(p.name())?);
        let dst = dst_dir.join(p.name());
        rename_excl(&src, &dst).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => VaultError::Exists(target_rel.clone()),
            _ => VaultError::from_io(p, e),
        })?;
        self.inner.record_own(p, None);
        self.inner.record_own(&target_rel, disk_state(&dst));
        self.inner.rebuild(vec![p.clone(), target_rel.clone()]);
        Ok(target_rel)
    }

    /// Delete = move to the Trash (or the configured dir). VaultService.swift:124-126.
    pub fn trash(&self, ps: &[RelPath]) -> Result<(), VaultError> {
        self.trash_items(ps).map(drop)
    }

    /// [`Vault::trash`] returning where each item went. All paths are validated first; items inside
    /// another listed folder are covered by it. On a mid-way failure the earlier items stay trashed.
    pub fn trash_items(&self, ps: &[RelPath]) -> Result<Vec<Trashed>, VaultError> {
        main_io::check("trash");
        let mut items: Vec<(&RelPath, PathBuf)> = Vec::with_capacity(ps.len());
        for p in ps {
            if p.is_root() {
                return Err(VaultError::RootNotAllowed);
            }
            let abs = self.abs_entry(p)?;
            fs::symlink_metadata(&abs).map_err(|e| VaultError::from_io(p, e))?;
            items.push((p, abs));
        }
        let keep: Vec<(&RelPath, PathBuf)> = items
            .iter()
            .filter(|(p, _)| !ps.iter().any(|q| q != *p && p.starts_with(q)))
            .cloned()
            .collect();
        let mut done = Vec::with_capacity(keep.len());
        let mut result = Ok(());
        for (p, abs) in keep {
            match self.move_to_trash(&abs) {
                Ok(to) => {
                    self.inner.record_own(p, None);
                    done.push(Trashed { path: p.clone(), trashed_to: to });
                }
                Err(e) => {
                    result = Err(VaultError::from_io(p, e));
                    break;
                }
            }
        }
        if !done.is_empty() {
            self.inner.rebuild(done.iter().map(|t| t.path.clone()).collect());
        }
        result.map(|()| done)
    }

    fn move_to_trash(&self, abs: &Path) -> io::Result<PathBuf> {
        match &self.inner.options.trash {
            TrashPolicy::System => trash_item(abs),
            TrashPolicy::Dir(dir) => {
                fs::create_dir_all(dir)?;
                let name = abs.file_name().and_then(|n| n.to_str()).unwrap_or("item");
                let (stem, ext) = match name.rfind('.') {
                    Some(i) if i > 0 => (&name[..i], &name[i..]),
                    _ => (name, ""),
                };
                for n in 0u32.. {
                    let candidate = if n == 0 { dir.join(name) } else { dir.join(format!("{stem} {n}{ext}")) };
                    match rename_excl(abs, &candidate) {
                        Ok(()) => return Ok(candidate),
                        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(e) => return Err(e),
                    }
                }
                unreachable!("u32 names exhausted")
            }
        }
    }

    /// Saves pasted/dropped image bytes next to the note: `<note dir>/assets/image-<unix>[-n].<ext>`
    /// (ext: trimmed of dots/spaces, lowercased, empty → png). Returns the vault-relative path; the
    /// markdown link is `assets/<name>` relative to the note. VaultService.swift:86-100.
    pub fn save_asset(&self, note: &RelPath, bytes: &[u8], ext: &str) -> Result<RelPath, VaultError> {
        main_io::check("save_asset");
        let clean = ext.trim_matches(|c| c == '.' || c == ' ').to_lowercase();
        let ext = if clean.is_empty() { "png".to_owned() } else { clean };
        if !ext.chars().all(char::is_alphanumeric) {
            return Err(VaultError::InvalidName(ext));
        }
        let dir_rel = note.parent().unwrap_or_default().join_rel(&RelPath::new("assets")?);
        let dir_abs = self.abs(&dir_rel)?;
        fs::create_dir_all(&dir_abs).map_err(|e| VaultError::from_io(&dir_rel, e))?;
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut counter = 0u32;
        loop {
            let name = if counter == 0 { format!("image-{stamp}.{ext}") } else { format!("image-{stamp}-{counter}.{ext}") };
            let rel = dir_rel.join_rel(&RelPath::new(&name)?);
            match atomic::write_new(&dir_abs.join(&name), bytes) {
                Ok(meta) => {
                    self.inner.record_own(&rel, Some((meta.modified().map_or(0, system_time_ns), meta.len())));
                    return Ok(rel);
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => counter += 1,
                Err(e) => return Err(VaultError::from_io(&rel, e)),
            }
        }
    }

    /// Every `*.md` under `dir` (recursive, hidden entries skipped — `allMarkdownFiles`), from the snapshot.
    pub fn all_markdown_files(&self, dir: &RelPath) -> Vec<RelPath> {
        let snap = self.snapshot();
        snap.find(dir).map(|id| snap.notes_under(id).map(|n| n.path.clone()).collect()).unwrap_or_default()
    }

    /// Classifies a watcher batch: which notes changed externally, which paths changed, full rescan?
    #[cfg(test)]
    pub(crate) fn classify(&self, events: &[FsEvent]) -> Classified {
        self.inner.classify(events)
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Classified {
    pub external_notes: BTreeSet<RelPath>,
    pub changed: BTreeSet<RelPath>,
    pub full: bool,
}

impl Inner {
    fn record_own(&self, p: &RelPath, state: DiskState) {
        let mut m = self.own_writes.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        m.retain(|_, (at, _)| now.duration_since(*at) < OWN_WRITE_TTL);
        m.insert(p.clone(), (now, state));
    }

    /// The disk still looks exactly like Sage left it → the event is ours.
    fn is_own(&self, p: &RelPath, abs: &Path) -> bool {
        let m = self.own_writes.lock().unwrap_or_else(|e| e.into_inner());
        match m.get(p) {
            Some((at, state)) if at.elapsed() < OWN_WRITE_TTL => disk_state(abs) == *state,
            _ => false,
        }
    }

    fn rel_lexical(&self, abs: &Path) -> Option<RelPath> {
        let rest = abs.strip_prefix(&self.root).ok()?;
        let parts: Option<Vec<&str>> = rest.components().map(|c| c.as_os_str().to_str()).collect();
        RelPath::new(&parts?.join("/")).ok()
    }

    fn classify(&self, events: &[FsEvent]) -> Classified {
        let mut c = Classified::default();
        for ev in events {
            if ev.flags.must_scan_subdirs {
                c.full = true;
            }
            let Some(rel) = self.rel_lexical(&ev.path) else {
                // The root itself or one of its ancestors changed (moved/deleted/unmounted).
                if self.root.starts_with(&ev.path) {
                    c.full = true;
                }
                continue;
            };
            if rel.is_root() {
                c.full = true;
                continue;
            }
            if rel.is_hidden() || rel.segments().any(|s| s == "assets") {
                continue;
            }
            let abs = self.root.join(rel.as_str());
            if self.is_own(&rel, &abs) {
                continue;
            }
            if rel.is_markdown() && !ev.flags.is_dir {
                c.external_notes.insert(rel.clone());
            }
            c.changed.insert(rel);
        }
        c
    }

    /// Pointer swap under the write lock; the previous snapshot is released after the lock (a 10k-node
    /// drop must not block readers on main).
    fn swap(&self, snap: TreeSnapshot) -> Arc<TreeSnapshot> {
        let snap = Arc::new(snap);
        let old = std::mem::replace(&mut *self.snapshot.write().unwrap_or_else(|e| e.into_inner()), snap.clone());
        drop(old);
        snap
    }

    fn mark_ready(&self) {
        let (m, cv) = &self.ready;
        *m.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }

    /// Full rebuild + swap, then `TreeChanged` (or `RootMissing` once when the root is gone).
    fn rebuild(&self, changed: Vec<RelPath>) -> Arc<TreeSnapshot> {
        let g = self.build_lock.lock().unwrap_or_else(|e| e.into_inner());
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let event = match tree::build(&self.root, generation) {
            Ok(snap) => {
                self.root_missing.store(false, Ordering::SeqCst);
                let s = self.swap(snap);
                Some((s, VaultEvent::TreeChanged { generation, changed }))
            }
            Err(e) => {
                if !self.root.exists() {
                    let name = self.snapshot.read().unwrap_or_else(|e| e.into_inner()).node(crate::NodeId::ROOT).name.clone();
                    let s = self.swap(TreeSnapshot::empty(generation, &name));
                    let first = !self.root_missing.swap(true, Ordering::SeqCst);
                    first.then_some((s, VaultEvent::RootMissing))
                } else {
                    log().error(&format!("vault tree build failed: {e}"));
                    None
                }
            }
        };
        drop(g);
        self.mark_ready();
        match event {
            Some((s, e)) => {
                self.subscribers.emit(&e);
                s
            }
            None => self.snapshot.read().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    /// After an own content write to an existing note: patch the snapshot in place of a rebuild.
    fn patch_or_rebuild(&self, p: &RelPath, modified: SystemTime, size: u64) {
        let g = self.build_lock.lock().unwrap_or_else(|e| e.into_inner());
        let cur = self.snapshot.read().unwrap_or_else(|e| e.into_inner()).clone();
        let generation = self.generation.load(Ordering::SeqCst) + 1;
        let patched = cur.find(p).and_then(|id| cur.with_note_updated(id, modified, size, generation));
        match patched {
            Some(next) if generation > 1 => {
                self.generation.store(generation, Ordering::SeqCst);
                self.swap(next);
                drop(g);
                self.subscribers.emit(&VaultEvent::TreeChanged { generation, changed: vec![p.clone()] });
            }
            _ => {
                drop(g);
                self.rebuild(vec![p.clone()]);
            }
        }
    }
}

/// Vault worker: initial build, then watcher batches (coalesced: everything already queued is merged).
fn worker(weak: Weak<Inner>, rx: Receiver<Msg>) {
    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(m) = rx.try_recv() {
            batch.push(m);
        }
        let Some(inner) = weak.upgrade() else { return };
        let mut initial = false;
        let mut events = Vec::new();
        for m in batch {
            match m {
                Msg::Initial => initial = true,
                Msg::Fs(evs) => events.extend(evs),
            }
        }
        if initial {
            inner.rebuild(vec![RelPath::root()]);
        }
        if events.is_empty() {
            continue;
        }
        let c = inner.classify(&events);
        for p in &c.external_notes {
            inner.subscribers.emit(&VaultEvent::NoteChangedOnDisk(p.clone()));
        }
        if c.full {
            inner.rebuild(vec![RelPath::root()]);
        } else if !c.changed.is_empty() {
            inner.rebuild(c.changed.into_iter().collect());
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Stop FSEvents first (its handler owns a sender), then close the worker channel.
        self.watcher.get_mut().unwrap_or_else(|e| e.into_inner()).take();
        self.tx.get_mut().unwrap_or_else(|e| e.into_inner()).take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kit_platform::fsevents::FsFlags;

    fn ev(path: PathBuf, modified: bool) -> FsEvent {
        FsEvent { path, flags: FsFlags { modified, created: !modified, ..FsFlags::default() } }
    }

    /// The second layer behind FSEvents' IgnoreSelf: an event for a path whose disk state still equals
    /// what Sage wrote is not external; any other change is.
    #[test]
    fn own_writes_are_not_external() {
        let dir = tempfile::tempdir().unwrap();
        let trash = tempfile::tempdir().unwrap();
        let opts = VaultOptions { watch: false, trash: TrashPolicy::Dir(trash.path().to_path_buf()) };
        let v = Vault::open_with(dir.path(), opts).unwrap();
        assert!(v.wait_ready(Duration::from_secs(5)));
        let root = v.root().to_path_buf();
        let p = RelPath::new("Встречи/план.md").unwrap();
        fs::create_dir(root.join("Встречи")).unwrap();
        v.write_atomic(&p, "mine", None).unwrap();
        let created = v.create_note(&RelPath::root(), "new").unwrap();
        let c = v.classify(&[ev(root.join(p.as_str()), true), ev(root.join(created.as_str()), false)]);
        assert!(c.external_notes.is_empty() && c.changed.is_empty(), "{c:?}");

        // Someone else changes the same file afterwards → external.
        std::thread::sleep(Duration::from_millis(5));
        fs::write(root.join(p.as_str()), "theirs, longer").unwrap();
        let c = v.classify(&[ev(root.join(p.as_str()), true)]);
        assert_eq!(c.external_notes.into_iter().collect::<Vec<_>>(), std::slice::from_ref(&p));

        // Hidden and assets paths are ignored; the root itself forces a rescan.
        let c = v.classify(&[ev(root.join(".git/index"), true), ev(root.join("assets/x.png"), false)]);
        assert_eq!(c, Classified::default());
        let c = v.classify(&[ev(root.clone(), true)]);
        assert!(c.full);
        // Removing what Sage removed is own; an external delete of another note is reported.
        v.trash_items(std::slice::from_ref(&created)).ok();
        fs::write(root.join("other.md"), "x").unwrap();
        fs::remove_file(root.join("other.md")).unwrap();
        let c = v.classify(&[ev(root.join(created.as_str()), true), ev(root.join("other.md"), true)]);
        assert_eq!(c.external_notes.into_iter().map(|p| p.as_str().to_owned()).collect::<Vec<_>>(), ["other.md"]);
    }
}

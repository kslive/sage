//! Per-vault chat store (specs/06 §8, ARCHITECTURE §6.9/§8.2): `<AS>/<dir>/chats/index.json` +
//! `chats/<UUID>.json`. Only the changed session (and the index) is written, atomically (temp + rename),
//! on the store's writer thread (writes are coalesced per session). `chats.json` (1.x) is only ever
//! read, by [`SessionStore::import_v1`].
//!
//! Undecodable session files are skipped, logged, and never overwritten (mutations of such a session
//! fail with `StoreError::Undecodable`). `open` never writes (the M6 migration guard is the existence of
//! `index.json`); a missing or broken index is rebuilt in memory from the session files.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use chrono::Utc;
use kit_platform::http::CancelToken;
use sage_core::chat_model::ChatContext;
use serde::{Deserialize, Serialize};

use super::model::{Message, MessageId, Role, SESSION_FORMAT, Session, SessionId, SessionMeta, title_from};
use crate::Subscription;

pub const INDEX_FILE: &str = "index.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    NotFound(SessionId),
    /// File exists but cannot be decoded (left untouched).
    Undecodable(String),
    Io(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::NotFound(id) => write!(f, "chat {id} not found"),
            StoreError::Undecodable(s) => write!(f, "undecodable: {s}"),
            StoreError::Io(s) => write!(f, "io: {s}"),
        }
    }
}

impl std::error::Error for StoreError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreEvent {
    /// Session content or metadata changed (also on create).
    Changed(SessionId),
    Removed(SessionId),
    /// `import_v1` finished with this many new sessions.
    Imported(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionHit {
    pub id: SessionId,
    pub title: String,
    /// Matching message (None = title match).
    pub message: Option<MessageId>,
    pub snippet: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Sessions in `chats.json`.
    pub total: usize,
    pub imported: usize,
    /// Already present in the 2.0 store (re-run of the import).
    pub skipped: usize,
}

#[derive(Serialize, Deserialize)]
struct IndexFile {
    v: u32,
    sessions: Vec<SessionMeta>,
}

enum Job {
    Write(Arc<Session>),
    Delete(SessionId),
    Index(Vec<SessionMeta>),
    Flush(mpsc::Sender<()>),
}

type Listener = Arc<dyn Fn(&StoreEvent) + Send + Sync>;

#[derive(Default)]
struct State {
    metas: HashMap<SessionId, SessionMeta>,
    cache: HashMap<SessionId, Arc<Session>>,
    broken: HashSet<SessionId>,
}

struct Inner {
    dir: PathBuf,
    state: Mutex<State>,
    tx: Mutex<mpsc::Sender<Job>>,
    listeners: Mutex<Vec<(u64, Listener)>>,
    next_listener: AtomicU64,
}

#[derive(Clone)]
pub struct SessionStore(Arc<Inner>);

fn log() -> kit_platform::log::Logger {
    kit_platform::log::Logger::new("chats")
}

impl SessionStore {
    /// `dir` = `<AS>/<dir_name>/chats` (created on first write). Reads the index (or rebuilds it in
    /// memory); blocking, call off main.
    pub fn open(dir: &Path) -> SessionStore {
        let mut state = State::default();
        let index = fs::read(dir.join(INDEX_FILE)).ok().and_then(|b| serde_json::from_slice::<IndexFile>(&b).ok());
        match index {
            Some(ix) => {
                for m in ix.sessions {
                    state.metas.insert(m.id, m);
                }
            }
            None => {
                if let Ok(rd) = fs::read_dir(dir) {
                    for e in rd.flatten() {
                        let p = e.path();
                        let Some(id) = session_id_of(&p) else { continue };
                        match read_session(&p) {
                            Ok(s) => {
                                state.metas.insert(id, s.meta());
                            }
                            Err(err) => {
                                log().error(&format!("chat file {id} skipped: {err}"));
                                state.broken.insert(id);
                            }
                        }
                    }
                }
            }
        }
        let (tx, rx) = mpsc::channel();
        let wdir = dir.to_path_buf();
        std::thread::Builder::new()
            .name("sage-chats-writer".into())
            .spawn(move || writer(wdir, rx))
            .expect("spawn chats writer");
        SessionStore(Arc::new(Inner {
            dir: dir.to_path_buf(),
            state: Mutex::new(state),
            tx: Mutex::new(tx),
            listeners: Mutex::new(Vec::new()),
            next_listener: AtomicU64::new(1),
        }))
    }

    pub fn dir(&self) -> &Path {
        &self.0.dir
    }

    /// Sessions of `vault` (1.x: sessions without `vaultPath` are not shown), newest first.
    pub fn list(&self, vault: &Path) -> Vec<SessionMeta> {
        let key = vault_key(vault);
        let st = self.0.state.lock().unwrap();
        let mut v: Vec<SessionMeta> =
            st.metas.values().filter(|m| m.vault_path.as_deref().map(trim_slash) == Some(key.as_str())).cloned().collect();
        v.sort_by_key(|m| std::cmp::Reverse(m.updated_at));
        v
    }

    pub fn meta(&self, id: SessionId) -> Option<SessionMeta> {
        self.0.state.lock().unwrap().metas.get(&id).cloned()
    }

    pub fn load(&self, id: SessionId) -> Result<Session, StoreError> {
        self.load_arc(id).map(|s| (*s).clone())
    }

    /// Shared, cached session (no copy).
    pub fn load_arc(&self, id: SessionId) -> Result<Arc<Session>, StoreError> {
        let mut st = self.0.state.lock().unwrap();
        self.load_locked(&mut st, id)
    }

    fn load_locked(&self, st: &mut State, id: SessionId) -> Result<Arc<Session>, StoreError> {
        if let Some(s) = st.cache.get(&id) {
            return Ok(s.clone());
        }
        if st.broken.contains(&id) {
            return Err(StoreError::Undecodable(id.to_string()));
        }
        if !st.metas.contains_key(&id) {
            return Err(StoreError::NotFound(id));
        }
        match read_session(&self.path_of(id)) {
            Ok(s) => {
                let s = Arc::new(s);
                st.cache.insert(id, s.clone());
                Ok(s)
            }
            Err(StoreError::Undecodable(e)) => {
                log().error(&format!("chat file {id} undecodable, left untouched: {e}"));
                st.broken.insert(id);
                Err(StoreError::Undecodable(e))
            }
            Err(e) => Err(e),
        }
    }

    pub fn create(&self, vault: &Path, scope: ChatContext) -> SessionId {
        let s = Session::new(Some(vault_key(vault)), scope);
        let id = s.id;
        self.insert(s);
        id
    }

    /// Insert or replace a whole session (import, tests).
    pub fn insert(&self, s: Session) {
        let id = s.id;
        let s = Arc::new(s);
        {
            let mut st = self.0.state.lock().unwrap();
            st.broken.remove(&id);
            st.metas.insert(id, s.meta());
            st.cache.insert(id, s.clone());
            self.send(Job::Write(s));
            self.send(Job::Index(index_of(&st)));
        }
        self.emit(&StoreEvent::Changed(id));
    }

    pub fn rename(&self, id: SessionId, title: &str) {
        let title = title.trim().to_string();
        self.log_err(self.mutate(id, false, |s| s.title = title));
    }

    pub fn set_pinned(&self, id: SessionId, on: bool) {
        self.log_err(self.mutate(id, false, |s| s.pinned = on));
    }

    /// Scope change (scope chip, specs/06 §6.1); stored per chat.
    pub fn set_context(&self, id: SessionId, ctx: ChatContext) {
        self.log_err(self.mutate(id, false, |s| s.context = ctx));
    }

    pub fn delete(&self, id: SessionId) {
        {
            let mut st = self.0.state.lock().unwrap();
            st.metas.remove(&id);
            st.cache.remove(&id);
            st.broken.remove(&id);
            self.send(Job::Delete(id));
            self.send(Job::Index(index_of(&st)));
        }
        self.emit(&StoreEvent::Removed(id));
    }

    /// Append a message; the first user message names an untitled chat (1.1.0 rule).
    pub fn append(&self, id: SessionId, m: Message) -> Result<(), StoreError> {
        self.mutate(id, true, move |s| {
            if s.title.is_empty() && m.role == Role::User {
                s.title = title_from(&m.text);
            }
            s.messages.push(m);
        })
    }

    /// Replace the message with the same id, or append it (streaming answers are saved this way).
    pub fn upsert(&self, id: SessionId, m: Message) -> Result<(), StoreError> {
        self.mutate(id, true, move |s| match s.messages.iter_mut().find(|x| x.id == m.id) {
            Some(x) => *x = m,
            None => s.messages.push(m),
        })
    }

    /// Edit one message in place (change card state, confirm state, …).
    pub fn update_message(&self, id: SessionId, msg: MessageId, f: impl FnOnce(&mut Message)) -> Result<(), StoreError> {
        self.mutate(id, false, move |s| {
            if let Some(m) = s.messages.iter_mut().find(|m| m.id == msg) {
                f(m)
            }
        })
    }

    /// Drop every message after `msg` (regenerate keeps the user message). Returns the removed messages
    /// (their `turn`s + applied changes drive «Отменить изменения прошлого ответа?»).
    pub fn truncate_after(&self, id: SessionId, msg: MessageId) -> Vec<Message> {
        self.truncate(id, msg, 1)
    }

    /// Drop `msg` and everything after it (edit & resend replaces the user message).
    pub fn truncate_from(&self, id: SessionId, msg: MessageId) -> Vec<Message> {
        self.truncate(id, msg, 0)
    }

    fn truncate(&self, id: SessionId, msg: MessageId, keep: usize) -> Vec<Message> {
        let mut removed = Vec::new();
        let r = self.mutate(id, true, |s| {
            if let Some(i) = s.message_index(msg) {
                removed = s.messages.split_off(i + keep);
            }
        });
        self.log_err(r);
        removed
    }

    /// Title and message-text search (rail search field). Blocking; call on a worker.
    pub fn search(&self, vault: &Path, q: &str, cancel: &CancelToken) -> Vec<SessionHit> {
        let needle = q.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for meta in self.list(vault) {
            if cancel.is_cancelled() {
                break;
            }
            if meta.title.to_lowercase().contains(&needle) {
                hits.push(SessionHit { id: meta.id, title: meta.title.clone(), message: None, snippet: meta.title });
                continue;
            }
            let cached = self.0.state.lock().unwrap().cache.get(&meta.id).cloned();
            let session = match cached {
                Some(s) => s,
                // Not cached: read without caching (searching must not load every chat into memory).
                None => match read_session(&self.path_of(meta.id)) {
                    Ok(s) => Arc::new(s),
                    Err(_) => continue,
                },
            };
            if let Some((m, snippet)) = session.messages.iter().find_map(|m| snippet(&m.text, &needle).map(|s| (m.id, s))) {
                hits.push(SessionHit { id: meta.id, title: meta.title.clone(), message: Some(m), snippet });
            }
        }
        hits
    }

    pub fn subscribe(&self, f: Arc<dyn Fn(&StoreEvent) + Send + Sync>) -> Subscription {
        let id = self.0.next_listener.fetch_add(1, Ordering::Relaxed);
        self.0.listeners.lock().unwrap().push((id, f));
        let weak = Arc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.listeners.lock().unwrap().retain(|(i, _)| *i != id);
            }
        })
    }

    /// Blocks until every queued write is on disk (quit, tests).
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        self.send(Job::Flush(tx));
        let _ = rx.recv();
    }

    /// M6: import every 1.x session from `chats.json` (never written; opened read-only). Idempotent:
    /// sessions already in the store are skipped. Undecodable → nothing imported, the file is copied to
    /// `chats/chats.v1-undecodable.json` (backup) and left in place; the index is still written so the
    /// migration runs once (the app shows one toast).
    pub fn import_v1(&self, chats_json: &Path) -> Result<ImportReport, StoreError> {
        let bytes = match fs::read(chats_json) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.write_index_now()?;
                return Ok(ImportReport::default());
            }
            Err(e) => return Err(StoreError::Io(e.to_string())),
        };
        let sessions = match super::import::decode_v1(&bytes) {
            Ok(s) => s,
            Err(e) => {
                fs::create_dir_all(&self.0.dir).map_err(io_err)?;
                // Backup = byte copy (the original stays untouched).
                let _ = fs::write(self.0.dir.join("chats.v1-undecodable.json"), &bytes);
                self.write_index_now()?;
                return Err(StoreError::Undecodable(e));
            }
        };
        let mut report = ImportReport { total: sessions.len(), ..Default::default() };
        for s in sessions {
            let exists = self.0.state.lock().unwrap().metas.contains_key(&s.id);
            if exists {
                report.skipped += 1;
            } else {
                report.imported += 1;
                self.insert(s);
            }
        }
        self.write_index_now()?;
        self.flush();
        self.emit(&StoreEvent::Imported(report.imported));
        Ok(report)
    }

    fn write_index_now(&self) -> Result<(), StoreError> {
        let index = index_of(&self.0.state.lock().unwrap());
        self.send(Job::Index(index));
        self.flush();
        if self.0.dir.join(INDEX_FILE).exists() { Ok(()) } else { Err(StoreError::Io("index not written".into())) }
    }

    fn mutate(&self, id: SessionId, touch: bool, f: impl FnOnce(&mut Session)) -> Result<(), StoreError> {
        {
            let mut st = self.0.state.lock().unwrap();
            let mut arc = self.load_locked(&mut st, id)?;
            st.cache.remove(&id);
            let s = Arc::make_mut(&mut arc);
            f(s);
            s.v = SESSION_FORMAT;
            if touch {
                s.updated_at = Utc::now();
            }
            st.metas.insert(id, s.meta());
            st.cache.insert(id, arc.clone());
            // Queued under the lock: concurrent mutations reach the writer in order.
            self.send(Job::Write(arc));
            self.send(Job::Index(index_of(&st)));
        }
        self.emit(&StoreEvent::Changed(id));
        Ok(())
    }

    fn path_of(&self, id: SessionId) -> PathBuf {
        self.0.dir.join(format!("{id}.json"))
    }

    fn send(&self, job: Job) {
        let _ = self.0.tx.lock().unwrap().send(job);
    }

    fn emit(&self, e: &StoreEvent) {
        let ls: Vec<Listener> = self.0.listeners.lock().unwrap().iter().map(|(_, f)| f.clone()).collect();
        for f in ls {
            f(e);
        }
    }

    fn log_err(&self, r: Result<(), StoreError>) {
        if let Err(e) = r {
            log().error(&format!("chat store: {e}"));
        }
    }
}

fn index_of(st: &State) -> Vec<SessionMeta> {
    let mut v: Vec<SessionMeta> = st.metas.values().cloned().collect();
    v.sort_by_key(|m| std::cmp::Reverse(m.updated_at));
    v
}

fn writer(dir: PathBuf, rx: mpsc::Receiver<Job>) {
    while let Ok(first) = rx.recv() {
        // Coalesce whatever is queued: latest version of each session, last index.
        let mut sessions: HashMap<SessionId, Arc<Session>> = HashMap::new();
        let mut order: Vec<SessionId> = Vec::new();
        let mut deletes: Vec<SessionId> = Vec::new();
        let mut index: Option<Vec<SessionMeta>> = None;
        let mut flushes = Vec::new();
        let mut next = Some(first);
        while let Some(job) = next.take() {
            match job {
                Job::Write(s) => {
                    deletes.retain(|d| *d != s.id);
                    if sessions.insert(s.id, s.clone()).is_none() {
                        order.push(s.id);
                    }
                }
                Job::Delete(id) => {
                    sessions.remove(&id);
                    order.retain(|x| *x != id);
                    deletes.push(id);
                }
                Job::Index(ix) => index = Some(ix),
                Job::Flush(tx) => flushes.push(tx),
            }
            next = rx.try_recv().ok();
        }
        if (!order.is_empty() || index.is_some()) && fs::create_dir_all(&dir).is_err() {
            log().error("chats dir not writable");
        }
        for id in order {
            let s = &sessions[&id];
            match serde_json::to_vec(&**s) {
                Ok(bytes) => {
                    if let Err(e) = write_atomic(&dir.join(format!("{id}.json")), &bytes) {
                        log().error(&format!("chat {id} not saved: {e}"));
                    }
                }
                Err(e) => log().error(&format!("chat {id} not encoded: {e}")),
            }
        }
        for id in deletes {
            let _ = fs::remove_file(dir.join(format!("{id}.json")));
        }
        if let Some(ix) = index {
            match serde_json::to_vec(&IndexFile { v: SESSION_FORMAT, sessions: ix }) {
                Ok(bytes) => {
                    if let Err(e) = write_atomic(&dir.join(INDEX_FILE), &bytes) {
                        log().error(&format!("chat index not saved: {e}"));
                    }
                }
                Err(e) => log().error(&format!("chat index not encoded: {e}")),
            }
        }
        for f in flushes {
            let _ = f.send(());
        }
    }
}

/// temp file in the same directory + rename (never a partial file under the final name).
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), uuid::Uuid::new_v4().simple()));
    let res = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn read_session(p: &Path) -> Result<Session, StoreError> {
    let bytes = fs::read(p).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { StoreError::Undecodable(format!("missing {}", p.display())) } else { io_err(e) }
    })?;
    let mut session: Session = serde_json::from_slice(&bytes).map_err(|e| StoreError::Undecodable(e.to_string()))?;
    // A previous 2.0 build may already have imported the original chat.
    for msg in &mut session.messages {
        super::import::clean_legacy_answer(msg);
    }
    Ok(session)
}

fn session_id_of(p: &Path) -> Option<SessionId> {
    if p.extension().and_then(|e| e.to_str()) != Some("json") {
        return None;
    }
    p.file_stem()?.to_str()?.parse().ok()
}

fn io_err(e: std::io::Error) -> StoreError {
    StoreError::Io(e.to_string())
}

fn trim_slash(s: &str) -> &str {
    if s.len() > 1 { s.trim_end_matches('/') } else { s }
}

fn vault_key(vault: &Path) -> String {
    trim_slash(&vault.to_string_lossy()).to_string()
}

/// −30 / +50 chars around the first case-insensitive match (palette snippet rule).
fn snippet(text: &str, needle_lower: &str) -> Option<String> {
    let lower: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let orig: Vec<char> = text.chars().collect();
    // Lowercasing can change char counts (rare); fall back to the lowered text then.
    let src = if lower.len() == orig.len() { &orig } else { &lower };
    let hay: String = lower.iter().collect();
    let byte = hay.find(needle_lower)?;
    let at = hay[..byte].chars().count();
    let from = at.saturating_sub(30);
    let to = (at + needle_lower.chars().count() + 50).min(src.len());
    let mut s: String = src[from..to].iter().collect();
    s = s.replace('\n', " ");
    if from > 0 {
        s.insert(0, '…');
    }
    if to < src.len() {
        s.push('…');
    }
    Some(s)
}

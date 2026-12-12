//! `EditorViewModel.swift` (save/switch part): the text of the CURRENTLY open note, the disk
//! snapshot, the 600 ms debounced save, the synchronous flush, note switching without recreating the
//! web view, external-change reconcile, git-sync save deferral and the rename carry-over.
//! Line refs: `Projects/EditorFeature/Sources/EditorViewModel.swift`.
//!
//! Invariants (data-loss guards, all ported):
//! - `text` always belongs to `loaded` (the file whose content is really in `text`); saves go ONLY to
//!   `loaded`, never to `target` (`:64-67`).
//! - no write when `text == disk` (phantom mtime bumps, `:68-70`).
//! - edits from the web view are ignored while switching (`:240-244`).
//! - Rust 2.0: worker writes and main-thread flushes are ordered by a write sequence under one
//!   lock, so a slow debounced write can never land after a newer flush (PORTING_NOTES).

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use sage_vault::RelPath;

use super::bridge::set_doc_prefix;
use super::io::{FlushOutcome, MainSender, NoteStore, Sched};

/// Swift `scheduleSave` debounce (`EditorViewModel.swift:258`).
pub const SAVE_DEBOUNCE: f64 = 0.6;
/// Stuck `gitSyncActive` guard (`EditorViewModel.swift:121-128`).
pub const SYNC_GUARD: f64 = 60.0;

/// What the host has to react to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    /// A switch finished: push the text into the web view unconditionally (re-syncs the JS epoch
    /// even for equal content + fresh undo history, `EditorView.swift:113-115`).
    Loaded,
    /// The open note was reloaded from disk (external change / git sync) → push it.
    Reloaded,
    /// Code changed `text` (toggle check, replace…) → push it.
    TextReplaced,
    /// A write landed (`sage.local.edit` → git on-change sync; «Изменено» time).
    Saved,
}

thread_local! {
    static SESSIONS: RefCell<HashMap<u64, Weak<EditorSession>>> = RefCell::new(HashMap::new());
}
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Runs `f` with the live session `id` (on the thread that created it — the main thread).
fn with_session(id: u64, f: impl FnOnce(&Rc<EditorSession>)) {
    let s = SESSIONS.with(|m| m.borrow().get(&id).and_then(Weak::upgrade));
    if let Some(s) = s {
        f(&s);
    }
}

/// Serializes writes: a write with a sequence ≤ the last written one is stale and skipped.
#[derive(Default)]
struct WriteOrder {
    last_seq: u64,
}

struct State {
    text: String,
    /// `fileURL`: the requested note (set before its read finishes).
    target: Option<RelPath>,
    /// `loadedURL`: the note whose content is in `text`.
    loaded: Option<RelPath>,
    /// `diskSnapshot`: the text as on disk (last load/write).
    disk: Arc<str>,
    modified: Option<SystemTime>,
    switching: bool,
    load_token: u64,
    git_sync_active: bool,
    pending_sync_save: bool,
    sync_guard: Option<Box<dyn Any>>,
    save_timer: Option<Box<dyn Any>>,
    /// Write sequence (shared order with the worker through `writes`).
    seq: u64,
    /// Sequence of the write `disk` reflects (worker results older than this are ignored).
    disk_seq: u64,
    /// Bumped on every change of `text` (outline/word count cache key).
    generation: u64,
    /// `sageSetDoc(<literal>,` prepared on the worker for the last load (consumed by the host).
    prepared_js: Option<String>,
    focused_block_start: Option<usize>,
    focused_block_end: Option<usize>,
}

/// Session event callback (main thread).
pub type Listener = Rc<dyn Fn(SessionEvent)>;

pub struct EditorSession {
    id: u64,
    store: Arc<dyn NoteStore>,
    sched: Rc<dyn Sched>,
    writes: Arc<Mutex<WriteOrder>>,
    st: RefCell<State>,
    listener: RefCell<Option<Listener>>,
    me: Weak<EditorSession>,
    in_listener: Cell<bool>,
}

impl Drop for EditorSession {
    fn drop(&mut self) {
        let _ = SESSIONS.try_with(|m| m.borrow_mut().remove(&self.id));
    }
}

impl EditorSession {
    pub fn new(store: Arc<dyn NoteStore>, sched: Rc<dyn Sched>) -> Rc<EditorSession> {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let s = Rc::new_cyclic(|me| EditorSession {
            id,
            store,
            sched,
            writes: Arc::new(Mutex::new(WriteOrder::default())),
            st: RefCell::new(State {
                text: String::new(),
                target: None,
                loaded: None,
                disk: Arc::from(""),
                modified: None,
                switching: false,
                load_token: 0,
                git_sync_active: false,
                pending_sync_save: false,
                sync_guard: None,
                save_timer: None,
                seq: 0,
                disk_seq: 0,
                generation: 0,
                prepared_js: None,
                focused_block_start: None,
                focused_block_end: None,
            }),
            listener: RefCell::new(None),
            me: me.clone(),
            in_listener: Cell::new(false),
        });
        SESSIONS.with(|m| m.borrow_mut().insert(id, Rc::downgrade(&s)));
        s
    }

    pub fn set_listener(&self, f: Listener) {
        *self.listener.borrow_mut() = Some(f);
    }

    fn emit(&self, e: SessionEvent) {
        let f = self.listener.borrow().clone();
        if let Some(f) = f {
            self.in_listener.set(true);
            f(e);
            self.in_listener.set(false);
        }
    }

    pub fn store(&self) -> &Arc<dyn NoteStore> {
        &self.store
    }

    // MARK: - reads

    pub fn text(&self) -> std::cell::Ref<'_, str> {
        std::cell::Ref::map(self.st.borrow(), |s| s.text.as_str())
    }

    pub fn target(&self) -> Option<RelPath> {
        self.st.borrow().target.clone()
    }

    pub fn loaded(&self) -> Option<RelPath> {
        self.st.borrow().loaded.clone()
    }

    pub fn modified(&self) -> Option<SystemTime> {
        self.st.borrow().modified
    }

    pub fn is_switching(&self) -> bool {
        self.st.borrow().switching
    }

    /// Unsaved edits (`text != diskSnapshot`).
    pub fn is_dirty(&self) -> bool {
        let s = self.st.borrow();
        s.text.as_str() != &*s.disk
    }

    pub fn generation(&self) -> u64 {
        self.st.borrow().generation
    }

    /// `sageSetDoc(<literal>,` built off main for the text just loaded (None after a code edit).
    pub fn take_prepared_js(&self) -> Option<String> {
        self.st.borrow_mut().prepared_js.take()
    }

    pub fn set_focused_block(&self, start: Option<usize>, end: Option<usize>) {
        let mut s = self.st.borrow_mut();
        s.focused_block_start = start;
        s.focused_block_end = end;
    }

    // MARK: - switching

    /// `switchTo(_:)`: flush the current note synchronously, then load `url` on the worker without
    /// recreating the editor. Emits [`SessionEvent::Loaded`] when the new text is in place.
    pub fn switch_to(&self, url: Option<RelPath>) {
        let flushed = self.flush_save();
        let mut s = self.st.borrow_mut();
        // Rename carry-over (`:211-222`): the old path vanished under unsaved edits (flush skipped) —
        // keep the edits and the disk text they were based on to re-apply them on the new path.
        let carried = (flushed == FlushOutcome::Missing).then(|| (std::mem::take(&mut s.text), s.disk.clone(), s.loaded.clone()));
        s.load_token += 1;
        let token = s.load_token;
        s.switching = true;
        s.target = url.clone();
        s.prepared_js = None;
        let Some(url) = url else {
            s.text.clear();
            s.disk = Arc::from("");
            s.loaded = None;
            s.modified = None;
            s.switching = false;
            s.generation += 1;
            drop(s);
            self.emit(SessionEvent::Loaded);
            return;
        };
        drop(s);
        let store = self.store.clone();
        let sched_main = self.main_hop();
        let id = self.id;
        self.sched.spawn(Box::new(move || {
            let doc = store.read(&url).ok();
            // Prepared off main: the disk snapshot copy and the escaped JS literal (switch budget).
            let (text, modified) = doc.map(|d| (d.text, Some(d.modified))).unwrap_or_default();
            let disk: Arc<str> = Arc::from(text.as_str());
            let js = set_doc_prefix(&text);
            sched_main(Box::new(move || {
                with_session(id, |s| s.on_loaded(token, url, text, disk, modified, js, carried));
            }));
        }));
    }

    #[allow(clippy::too_many_arguments)]
    fn on_loaded(
        &self,
        token: u64,
        url: RelPath,
        text: String,
        disk: Arc<str>,
        modified: Option<SystemTime>,
        js: String,
        carried: Option<(String, Arc<str>, Option<RelPath>)>,
    ) {
        {
            let mut s = self.st.borrow_mut();
            if s.load_token != token {
                return; // a newer switch started; its load wins
            }
            let carry = carried.filter(|(ctext, csnap, prev)| prev.as_ref() != Some(&url) && *ctext != **csnap && *text == **csnap);
            s.loaded = Some(url);
            s.modified = modified;
            s.generation += 1;
            match carry {
                Some((ctext, _, _)) => {
                    s.text = ctext;
                    s.disk = disk;
                    s.prepared_js = None;
                }
                None => {
                    s.text = text;
                    s.disk = disk;
                    s.prepared_js = Some(js);
                }
            }
            s.switching = false;
        }
        if self.is_dirty() {
            self.flush_save();
        }
        self.emit(SessionEvent::Loaded);
    }

    /// `adoptWebText(_:)`: accept the JS buffer pulled before a switch (unsent debounce tail).
    /// Only outside a switch and with a loaded note; lands on disk with the switch's flush.
    pub fn adopt_web_text(&self, latest: String) {
        let mut s = self.st.borrow_mut();
        if s.switching || s.loaded.is_none() || latest == s.text {
            return;
        }
        s.text = latest;
        s.generation += 1;
    }

    /// `onEditorText(_:)`: an edit from the web view, applied only to the current note and never
    /// while switching (the tail of the previous file must not land in the new one).
    pub fn on_editor_text(&self, new_text: String) {
        {
            let mut s = self.st.borrow_mut();
            if s.switching || s.target.is_none() || new_text == s.text {
                return;
            }
            s.text = new_text;
            s.generation += 1;
        }
        self.schedule_save();
    }

    // MARK: - saves

    /// `flushSave()`: write NOW, synchronously on the main thread (switch, quit, rename, image insert,
    /// git sync) — even during a git sync («обязан записать»).
    pub fn flush_save(&self) -> FlushOutcome {
        let (url, seq) = {
            let mut s = self.st.borrow_mut();
            s.save_timer = None;
            s.pending_sync_save = false;
            let Some(url) = s.loaded.clone() else { return FlushOutcome::Written };
            if s.text.as_str() == &*s.disk {
                return FlushOutcome::Written;
            }
            s.seq += 1;
            (url, s.seq)
        };
        let outcome = {
            let mut order = self.writes.lock().unwrap_or_else(|e| e.into_inner());
            let s = self.st.borrow();
            let r = self.store.flush_write(&url, &s.text);
            if r == FlushOutcome::Written {
                order.last_seq = seq;
            }
            r
        };
        if outcome == FlushOutcome::Written {
            {
                let mut s = self.st.borrow_mut();
                s.disk = Arc::from(s.text.as_str());
                s.disk_seq = seq;
                s.modified = Some(SystemTime::now());
            }
            self.emit_saved();
        }
        outcome
    }

    fn emit_saved(&self) {
        // Saved is informational; a flush inside a listener callback must not re-enter it.
        if !self.in_listener.get() {
            self.emit(SessionEvent::Saved);
        }
    }

    /// `scheduleSave()`: one 600 ms debounce; the write runs on the I/O worker.
    pub fn schedule_save(&self) {
        let mut s = self.st.borrow_mut();
        s.save_timer = None;
        let Some(url) = s.loaded.clone() else { return };
        if s.text.as_str() == &*s.disk {
            return;
        }
        let snapshot: Arc<str> = Arc::from(s.text.as_str());
        let me = self.me.clone();
        s.save_timer = Some(self.sched.after(
            SAVE_DEBOUNCE,
            Box::new(move || {
                if let Some(me) = me.upgrade() {
                    me.fire_save(&url, snapshot.clone());
                }
            }),
        ));
    }

    fn fire_save(&self, url: &RelPath, snapshot: Arc<str>) {
        let seq = {
            let mut s = self.st.borrow_mut();
            s.save_timer = None;
            if s.loaded.as_ref() != Some(url) || snapshot == s.disk {
                return;
            }
            if s.git_sync_active {
                s.pending_sync_save = true;
                return;
            }
            s.seq += 1;
            s.seq
        };
        let store = self.store.clone();
        let writes = self.writes.clone();
        let hop = self.main_hop();
        let id = self.id;
        let url = url.clone();
        self.sched.spawn(Box::new(move || {
            let written = {
                let mut order = writes.lock().unwrap_or_else(|e| e.into_inner());
                if seq <= order.last_seq || !store.exists(&url) {
                    false
                } else {
                    match store.write(&url, &snapshot) {
                        Ok(()) => {
                            order.last_seq = seq;
                            true
                        }
                        Err(e) => {
                            kit_platform::log::Logger::new("editor").error(&format!("save failed: {e}"));
                            false
                        }
                    }
                }
            };
            if written {
                hop(Box::new(move || with_session(id, |s| s.on_saved(seq, url, snapshot))));
            }
        }));
    }

    fn on_saved(&self, seq: u64, url: RelPath, snapshot: Arc<str>) {
        {
            let mut s = self.st.borrow_mut();
            if s.loaded.as_ref() != Some(&url) || seq <= s.disk_seq {
                return;
            }
            s.disk = snapshot;
            s.disk_seq = seq;
            s.modified = Some(SystemTime::now());
        }
        self.emit_saved();
    }

    // MARK: - external changes / git sync

    /// `reconcileExternal()`: the open note changed on disk (git pull, Finder, another app). Reload
    /// it ONLY without unsaved edits; with edits the user's version stays (the remote one is in git).
    /// Emits [`SessionEvent::Reloaded`] when the text was replaced.
    pub fn reconcile_external(&self) {
        let (url, token) = {
            let s = self.st.borrow();
            let Some(url) = s.loaded.clone() else { return };
            if s.switching || s.text.as_str() != &*s.disk {
                return;
            }
            (url, s.load_token)
        };
        let store = self.store.clone();
        let hop = self.main_hop();
        let id = self.id;
        self.sched.spawn(Box::new(move || {
            let Ok(doc) = store.read(&url) else { return };
            let disk: Arc<str> = Arc::from(doc.text.as_str());
            let js = set_doc_prefix(&doc.text);
            hop(Box::new(move || {
                with_session(id, |s| {
                    {
                        let mut st = s.st.borrow_mut();
                        // Re-checked on main: no switch and no typing since the read started.
                        if st.load_token != token || st.loaded.as_ref() != Some(&url) || st.text.as_str() != &*st.disk {
                            return;
                        }
                        if *doc.text == *st.disk {
                            return;
                        }
                        st.text = doc.text;
                        st.disk = disk;
                        st.modified = Some(doc.modified);
                        st.generation += 1;
                        st.prepared_js = Some(js);
                    }
                    s.emit(SessionEvent::Reloaded);
                })
            }));
        }));
    }

    /// `gitSyncBegan()`: debounced saves are deferred until [`EditorSession::git_sync_ended`] (a write
    /// in the middle of `pull --rebase` breaks it); a 60 s guard auto-ends a stuck sync.
    pub fn git_sync_began(&self) {
        let me = self.me.clone();
        let guard = self.sched.after(
            SYNC_GUARD,
            Box::new(move || {
                if let Some(me) = me.upgrade()
                    && me.st.borrow().git_sync_active
                {
                    me.git_sync_ended();
                }
            }),
        );
        let mut s = self.st.borrow_mut();
        s.git_sync_active = true;
        s.sync_guard = Some(guard);
    }

    /// `gitSyncEnded()`: writes a save deferred during the sync and returns true (the caller then
    /// skips `reconcile_external`: the disk already equals the text).
    pub fn git_sync_ended(&self) -> bool {
        let pending = {
            let mut s = self.st.borrow_mut();
            s.sync_guard = None;
            s.git_sync_active = false;
            let p = s.pending_sync_save;
            s.pending_sync_save = false;
            p && s.text.as_str() != &*s.disk
        };
        if !pending {
            return false;
        }
        self.flush_save();
        true
    }

    // MARK: - assets

    /// `saveAsset(_:ext:)`: image bytes → `<note dir>/assets/…` on the worker; `done` gets the link
    /// path relative to the note (`assets/image-….png`) or None.
    pub fn save_asset(&self, bytes: Vec<u8>, ext: String, done: Box<dyn FnOnce(Option<String>)>) {
        let Some(note) = self.st.borrow().target.clone() else {
            done(None);
            return;
        };
        let store = self.store.clone();
        let hop = self.main_hop();
        let done_id = register_done(done);
        self.sched.spawn(Box::new(move || {
            let rel = store.save_asset(&note, &bytes, &ext).ok().map(|asset| {
                let dir = note.parent().unwrap_or_default();
                let full = asset.as_str();
                let base = dir.as_str();
                if base.is_empty() { full.to_owned() } else { full.strip_prefix(base).map(|r| r.trim_start_matches('/').to_owned()).unwrap_or_else(|| full.to_owned()) }
            });
            hop(Box::new(move || take_done(done_id, rel)));
        }));
    }

    // MARK: - code edits (`:272-379`)

    pub fn toggle_check(&self, line: usize) {
        {
            let mut s = self.st.borrow_mut();
            let mut lines: Vec<String> = s.text.split('\n').map(str::to_owned).collect();
            let Some(current) = lines.get(line).cloned() else { return };
            if current.contains("- [ ]") {
                lines[line] = current.replace("- [ ]", "- [x]");
            } else if current.to_lowercase().contains("- [x]") {
                lines[line] = replace_case_insensitive(&current, "- [x]", "- [ ]");
            }
            s.text = lines.join("\n");
            s.generation += 1;
        }
        self.after_code_edit();
    }

    /// Insert the result right after the focused block (under the caret).
    pub fn insert_after_focused_block(&self, result: &str) {
        if result.is_empty() {
            return;
        }
        {
            let mut s = self.st.borrow_mut();
            if let Some(end) = s.focused_block_end {
                let mut lines: Vec<String> = s.text.split('\n').map(str::to_owned).collect();
                let at = end.min(lines.len());
                lines.splice(at..at, [String::new(), result.to_owned()]);
                s.text = lines.join("\n");
            } else {
                if !s.text.ends_with('\n') && !s.text.is_empty() {
                    s.text.push_str("\n\n");
                }
                s.text.push_str(result);
            }
            s.generation += 1;
        }
        self.after_code_edit();
    }

    /// Replace the whole text («Улучшить» → «Заменить»).
    pub fn replace_whole_text(&self, result: &str) {
        if result.is_empty() {
            return;
        }
        {
            let mut s = self.st.borrow_mut();
            s.text = result.to_owned();
            s.generation += 1;
        }
        self.after_code_edit();
    }

    /// Replace the focused block's lines (falls back to the whole text without a focused block).
    pub fn replace_focused_block(&self, result: &str) {
        let (start, end) = {
            let s = self.st.borrow();
            (s.focused_block_start, s.focused_block_end)
        };
        let (Some(start), Some(end), false) = (start, end, result.is_empty()) else {
            self.replace_whole_text(result);
            return;
        };
        {
            let mut s = self.st.borrow_mut();
            let mut lines: Vec<String> = s.text.split('\n').map(str::to_owned).collect();
            if start > lines.len() {
                return;
            }
            let stop = end.min(lines.len()).max(start);
            lines.splice(start..stop, result.split('\n').map(str::to_owned));
            s.text = lines.join("\n");
            s.generation += 1;
        }
        self.after_code_edit();
    }

    fn after_code_edit(&self) {
        self.st.borrow_mut().prepared_js = None;
        self.schedule_save();
        self.emit(SessionEvent::TextReplaced);
    }

    /// Send-able hop back to the main thread (from the scheduler).
    fn main_hop(&self) -> MainSender {
        self.sched.main_sender()
    }

    #[cfg(test)]
    pub(crate) fn set_text_for_test(&self, t: &str) {
        let mut s = self.st.borrow_mut();
        s.text = t.to_owned();
        s.generation += 1;
    }

    #[cfg(test)]
    pub(crate) fn disk_for_test(&self) -> String {
        self.st.borrow().disk.to_string()
    }
}

type DoneFn = Box<dyn FnOnce(Option<String>)>;

// One-shot main-thread completions (not Send) parked by id while the worker runs.
thread_local! {
    static DONES: RefCell<HashMap<u64, DoneFn>> = RefCell::new(HashMap::new());
}
static NEXT_DONE: AtomicU64 = AtomicU64::new(1);

fn register_done(f: DoneFn) -> u64 {
    let id = NEXT_DONE.fetch_add(1, Ordering::Relaxed);
    DONES.with(|d| d.borrow_mut().insert(id, f));
    id
}

fn take_done(id: u64, v: Option<String>) {
    let f = DONES.with(|d| d.borrow_mut().remove(&id));
    if let Some(f) = f {
        f(v);
    }
}

/// `replacingOccurrences(of:with:options: .caseInsensitive)` for an ASCII needle.
fn replace_case_insensitive(s: &str, needle: &str, with: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(pos) = lower[i..].find(needle) {
        out.push_str(&s[i..i + pos]);
        out.push_str(with);
        i += pos + needle.len();
    }
    out.push_str(&s[i..]);
    out
}

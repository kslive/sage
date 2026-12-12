//! [`ModelsService`]: install state, downloads with honest in-flight progress, cancel, delete
//! (`ModelService.swift` LLM part, rebuilt on `kit_llm::hub`).
//!
//! * **State is cached.** [`ModelsService::new`] stats the catalog once (≈ 60 `stat`s, no reads);
//!   [`ModelsService::state`] never touches the disk, so the UI may call it on the main thread.
//!   [`ModelsService::refresh`] re-scans (after an external change).
//! * **Installed** = every manifest file present with its pinned size. 1.1.0 parity for the Qwen3
//!   («Прошлое поколение») snapshots HubApi wrote: `config.json` + any `*.safetensors` also counts
//!   (`ModelStorage.isValidModelDir`), unless a 2.0 download of that repo is unfinished (marker file).
//! * **Progress** = bytes of manifest files already complete + bytes written so far for the file in
//!   flight (kit keeps it in a temp file until verified), out of the exact manifest total; polled at
//!   10 Hz on the download's own thread and never stepping back (rule 9). While kit hashes a finished
//!   file (the bytes left `in_flight` but the file is not in place yet) the state is
//!   [`ModelState::Verifying`], so a large shard never looks frozen.
//! * **Integrity**: before any transfer the Hub listing at the pinned commit must equal the catalog
//!   manifest (files, sizes, LFS SHA-256); kit then verifies every transferred file against that
//!   listing, and at the end every manifest size is checked. Gigabytes are hashed once.
//! * **Cancel / resume**: cancel aborts the transfer at once; completed files stay, so the next
//!   download continues with the first missing file. Nothing is ever deleted except by [`ModelsService::delete`],
//!   which is refused while that model downloads (the 1.x Qwen3 8B DWQ is never touched).
//!
//! Subscribers are called on the download thread (or the caller's thread for `delete`/`refresh`);
//! UI code hops to main with `kit_platform::main_thread::run_on_main`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use kit_llm::LlmError;
use kit_platform::http::{self, CancelToken};

use super::catalog::{self, ModelSpec};
use super::Subscribers;
use crate::Subscription;

/// File in `<root>/<repo>` while a 2.0 download of the repo is unfinished.
const MARKER: &str = ".sage-download";
/// Progress poll interval (≤ 10 Hz to the UI).
const POLL: Duration = Duration::from_millis(100);

/// Where the models live and where they come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelsConfig {
    /// Models root: a repo lands in `<root>/<owner>/<name>` (prod `<AS>/Sage/models/llm/models`, the
    /// 1.x HubApi layout; dev `~/Library/Caches/Sage RS/models/llm`).
    pub root: PathBuf,
    /// Hugging Face endpoint (`kit_llm::hub::HF_ENDPOINT`; tests: a local mock).
    pub endpoint: String,
    /// The models this service manages (`catalog::all()`; tests: small fixture specs).
    pub catalog: &'static [ModelSpec],
}

impl ModelsConfig {
    /// The app's configuration: the real catalog from Hugging Face into `root`.
    pub fn new(root: impl Into<PathBuf>) -> ModelsConfig {
        ModelsConfig { root: root.into(), endpoint: kit_llm::hub::HF_ENDPOINT.to_owned(), catalog: catalog::all() }
    }
}

/// Install state of one model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelState {
    NotInstalled,
    /// Bytes on disk + in flight out of the exact download size; `done` never decreases.
    Downloading { done: u64, total: u64 },
    /// Transfer finished; checking sizes and SHA-256.
    Verifying,
    Installed,
    /// The last download failed (technical detail for «Подробности»).
    Failed(String),
}

impl ModelState {
    pub fn is_installed(&self) -> bool {
        matches!(self, ModelState::Installed)
    }

    /// A download job is running (downloading or verifying).
    pub fn is_busy(&self) -> bool {
        matches!(self, ModelState::Downloading { .. } | ModelState::Verifying)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelError {
    /// Not a catalog id.
    UnknownModel(String),
    /// Delete refused: the model is downloading.
    Downloading,
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelError::UnknownModel(id) => write!(f, "unknown model {id}"),
            ModelError::Downloading => f.write_str("the model is downloading"),
        }
    }
}

impl std::error::Error for ModelError {}

struct Job {
    cancel: CancelToken,
    state: ModelState,
    /// `download` was called again while the cancelled transfer was still winding down.
    restart: bool,
}

#[derive(Default)]
struct St {
    installed: HashMap<&'static str, bool>,
    jobs: HashMap<&'static str, Job>,
    failed: HashMap<&'static str, String>,
}

impl St {
    fn state(&self, id: &str) -> ModelState {
        if let Some(job) = self.jobs.get(id) {
            if job.cancel.is_cancelled() && !job.restart {
                return if self.installed.get(id).copied().unwrap_or(false) {
                    ModelState::Installed
                } else {
                    ModelState::NotInstalled
                };
            }
            return job.state.clone();
        }
        if let Some(msg) = self.failed.get(id) {
            return ModelState::Failed(msg.clone());
        }
        if self.installed.get(id).copied().unwrap_or(false) { ModelState::Installed } else { ModelState::NotInstalled }
    }
}

struct Event {
    id: &'static str,
    state: ModelState,
}

struct Inner {
    cfg: ModelsConfig,
    st: Mutex<St>,
    subs: Arc<Subscribers<Event>>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, id: &'static str) {
        let state = self.lock().state(id);
        self.subs.emit(&Event { id, state });
    }

    /// Updates a running job's state (unless it was cancelled meanwhile).
    fn set_job_state(&self, id: &'static str, state: ModelState) {
        {
            let mut st = self.lock();
            let Some(job) = st.jobs.get_mut(id) else { return };
            if job.state == state {
                return;
            }
            job.state = state;
        }
        self.emit(id);
    }
}

/// Local model install state and downloads. `Clone + Send + Sync` handle.
#[derive(Clone)]
pub struct ModelsService {
    inner: Arc<Inner>,
}

impl ModelsService {
    /// Scans the catalog under `cfg.root` (stat only, < 1 ms) and returns the service.
    pub fn new(cfg: ModelsConfig) -> ModelsService {
        let svc = ModelsService { inner: Arc::new(Inner { cfg, st: Mutex::new(St::default()), subs: Subscribers::new() }) };
        let scanned = svc.scan();
        svc.inner.lock().installed = scanned;
        svc
    }

    pub fn config(&self) -> &ModelsConfig {
        &self.inner.cfg
    }

    fn scan(&self) -> HashMap<&'static str, bool> {
        self.inner.cfg.catalog.iter().map(|m| (m.id, is_installed(&self.inner.cfg.root, m))).collect()
    }

    /// Catalog entry of `id` (of this service's catalog).
    pub fn spec(&self, id: &str) -> Option<&'static ModelSpec> {
        self.inner.cfg.catalog.iter().find(|m| m.id == id)
    }

    /// Re-scans the disk (e.g. a model folder was removed in Finder) and notifies changed models.
    pub fn refresh(&self) {
        let scanned = self.scan();
        let changed: Vec<&'static str> = {
            let mut st = self.inner.lock();
            let changed = scanned.iter().filter(|(id, v)| st.installed.get(*id) != Some(v)).map(|(id, _)| *id).collect();
            st.installed = scanned;
            changed
        };
        for id in changed {
            self.inner.emit(id);
        }
    }

    /// Cached state (no disk access).
    pub fn state(&self, id: &str) -> ModelState {
        self.inner.lock().state(id)
    }

    /// Installed models, catalog order.
    pub fn installed(&self) -> Vec<&'static ModelSpec> {
        let st = self.inner.lock();
        self.inner.cfg.catalog.iter().filter(|m| st.installed.get(m.id).copied().unwrap_or(false)).collect()
    }

    /// A download job of `id` exists (running, verifying, or a cancelled transfer still winding down) —
    /// `ModelService.isDownloading` (UI reconnection after navigation).
    pub fn is_downloading(&self, id: &str) -> bool {
        self.inner.lock().jobs.contains_key(id)
    }

    /// Snapshot directory of an installed model (`<root>/<repo>`).
    pub fn model_dir(&self, id: &str) -> Option<PathBuf> {
        let spec = self.spec(id)?;
        self.inner.lock().installed.get(spec.id).copied().unwrap_or(false).then(|| self.dir_of(spec))
    }

    fn dir_of(&self, spec: &ModelSpec) -> PathBuf {
        kit_llm::hub::model_dir(&self.inner.cfg.root, spec.repo)
    }

    /// Starts downloading `id` on a background thread (no-op when installed, unknown or already
    /// downloading). Progress, verification and the result arrive through [`ModelsService::subscribe`].
    pub fn download(&self, id: &str) {
        let Some(spec) = self.spec(id) else { return };
        {
            let mut st = self.inner.lock();
            if st.installed.get(spec.id).copied().unwrap_or(false) {
                return;
            }
            if let Some(job) = st.jobs.get_mut(spec.id) {
                if job.cancel.is_cancelled() && !job.restart {
                    job.restart = true;
                    drop(st);
                    self.inner.emit(spec.id);
                }
                return;
            }
            st.failed.remove(spec.id);
            st.jobs.insert(
                spec.id,
                Job {
                    cancel: CancelToken::new(),
                    state: ModelState::Downloading { done: 0, total: spec.size_bytes },
                    restart: false,
                },
            );
        }
        self.inner.emit(spec.id);
        let inner = self.inner.clone();
        std::thread::Builder::new()
            .name(format!("sage-model-dl-{}", spec.id))
            .spawn(move || run_job(&inner, spec))
            .expect("spawn model download thread");
    }

    /// Cancels a running download (the UI flips to «Скачать» at once; finished files are kept).
    pub fn cancel(&self, id: &str) {
        let cancelled = {
            let mut st = self.inner.lock();
            match st.jobs.get_mut(id) {
                Some(job) => {
                    job.restart = false;
                    job.cancel.cancel();
                    true
                }
                None => false,
            }
        };
        if cancelled && let Some(spec) = self.spec(id) {
            self.inner.emit(spec.id);
        }
    }

    /// Deletes the snapshot directory of `id`. Refused while it downloads. The removal runs on a
    /// worker thread; the state flips to `NotInstalled` (or `Failed`) when it is done.
    pub fn delete(&self, id: &str) -> Result<(), ModelError> {
        let spec = self.spec(id).ok_or_else(|| ModelError::UnknownModel(id.to_owned()))?;
        if self.inner.lock().jobs.contains_key(spec.id) {
            return Err(ModelError::Downloading);
        }
        let (inner, dir) = (self.inner.clone(), self.dir_of(spec));
        std::thread::Builder::new()
            .name("sage-model-delete".into())
            .spawn(move || {
                let res = match std::fs::remove_dir_all(&dir) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                    _ => Ok(()),
                };
                {
                    let mut st = inner.lock();
                    let still = is_installed(&inner.cfg.root, spec);
                    st.installed.insert(spec.id, still);
                    match res {
                        Err(msg) => st.failed.insert(spec.id, msg),
                        Ok(()) => st.failed.remove(spec.id),
                    };
                }
                inner.emit(spec.id);
            })
            .expect("spawn model delete thread");
        Ok(())
    }

    /// `f(id, state)` after every state change (see module docs for the calling thread).
    pub fn subscribe(&self, f: ModelCallback) -> Subscription {
        self.inner.subs.add(Arc::new(move |e: &Event| f(e.id, &e.state)))
    }
}

/// [`ModelsService::subscribe`] callback: `(model id, new state)`.
pub type ModelCallback = Arc<dyn Fn(&str, &ModelState) + Send + Sync>;

/// Installed per the module docs (stat only).
fn is_installed(root: &Path, spec: &ModelSpec) -> bool {
    let dir = kit_llm::hub::model_dir(root, spec.repo);
    let complete = spec
        .files
        .iter()
        .all(|f| std::fs::metadata(dir.join(f.name)).is_ok_and(|m| m.is_file() && m.len() == f.size));
    complete || (spec.is_previous_gen() && !dir.join(MARKER).exists() && kit_llm::hub::is_downloaded(&dir))
}

/// Bytes of manifest files already complete in `dir`.
fn complete_bytes(dir: &Path, spec: &ModelSpec) -> u64 {
    spec.files
        .iter()
        .filter(|f| std::fs::metadata(dir.join(f.name)).is_ok_and(|m| m.len() == f.size))
        .map(|f| f.size)
        .sum()
}

enum JobEnd {
    Installed,
    Cancelled,
    Failed(String),
}

fn run_job(inner: &Arc<Inner>, spec: &'static ModelSpec) {
    loop {
        let cancel = match inner.lock().jobs.get(spec.id) {
            Some(job) => job.cancel.clone(),
            None => return,
        };
        let end = download_once(inner, spec, &cancel);
        let restart = {
            let mut st = inner.lock();
            let restart = st.jobs.get(spec.id).is_some_and(|j| j.restart);
            if restart {
                let job = st.jobs.get_mut(spec.id).expect("job");
                *job = Job {
                    cancel: CancelToken::new(),
                    state: ModelState::Downloading { done: 0, total: spec.size_bytes },
                    restart: false,
                };
            } else {
                st.jobs.remove(spec.id);
                match &end {
                    JobEnd::Installed => {
                        st.installed.insert(spec.id, true);
                    }
                    JobEnd::Failed(msg) => {
                        st.failed.insert(spec.id, msg.clone());
                    }
                    JobEnd::Cancelled => {}
                }
            }
            restart
        };
        inner.emit(spec.id);
        if !restart {
            return;
        }
    }
}

fn download_once(inner: &Arc<Inner>, spec: &'static ModelSpec, cancel: &CancelToken) -> JobEnd {
    let root = &inner.cfg.root;
    let dir = kit_llm::hub::model_dir(root, spec.repo);
    if let Err(msg) = check_listing(&inner.cfg.endpoint, spec, cancel) {
        return if cancel.is_cancelled() { JobEnd::Cancelled } else { JobEnd::Failed(msg) };
    }
    if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(MARKER), spec.revision.unwrap_or("main")))
    {
        return JobEnd::Failed(e.to_string());
    }
    let total = spec.size_bytes;
    let in_flight = AtomicU64::new(0);
    let stop = AtomicBool::new(false);
    let result = std::thread::scope(|s| {
        s.spawn(|| {
            let mut shown = 0u64;
            while !stop.load(Ordering::SeqCst) {
                let done = (complete_bytes(&dir, spec) + in_flight.load(Ordering::Relaxed)).min(total);
                if done > shown {
                    shown = done;
                    inner.set_job_state(spec.id, ModelState::Downloading { done, total });
                } else if done < shown {
                    // Never step back: a transferred file has left `in_flight` and kit is checking its
                    // SHA-256 before moving it into `dir` (≈1 s per GB) — say so instead of freezing.
                    inner.set_job_state(spec.id, ModelState::Verifying);
                }
                std::thread::sleep(POLL);
            }
        });
        let r = kit_llm::hub::download_from(&inner.cfg.endpoint, spec.repo, root, spec.revision, cancel, &|bytes| {
            in_flight.store(bytes, Ordering::Relaxed)
        });
        stop.store(true, Ordering::SeqCst);
        r
    });
    match result {
        Err(LlmError::Cancelled) => return JobEnd::Cancelled,
        Err(_) if cancel.is_cancelled() => return JobEnd::Cancelled,
        Err(e) => return JobEnd::Failed(e.to_string()),
        Ok(_) => {}
    }
    // Every byte is on disk now (the 10 Hz poll may have missed the last file landing).
    inner.set_job_state(spec.id, ModelState::Downloading { done: total, total });
    inner.set_job_state(spec.id, ModelState::Verifying);
    if let Err(msg) = verify(&dir, spec) {
        return JobEnd::Failed(msg);
    }
    let _ = std::fs::remove_file(dir.join(MARKER));
    JobEnd::Installed
}

/// Every manifest file is in place with its pinned size (content hashes were checked by kit while
/// transferring, against a listing [`check_listing`] matched to the catalog).
fn verify(dir: &Path, spec: &ModelSpec) -> Result<(), String> {
    for f in spec.files {
        let meta = std::fs::metadata(dir.join(f.name)).map_err(|_| format!("“{}” is missing.", f.name))?;
        if meta.len() != f.size {
            return Err(format!("The downloaded file “{}” is corrupted.", f.name));
        }
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct Listing {
    sha: Option<String>,
    siblings: Vec<kit_llm::hub::RepoFile>,
}

/// The Hub listing at the pinned commit equals the catalog manifest: same files, sizes and LFS
/// SHA-256. kit then verifies every transferred file against that listing, so the bytes on disk are
/// exactly the pinned ones — without hashing gigabytes a second time.
fn check_listing(endpoint: &str, spec: &ModelSpec, cancel: &CancelToken) -> Result<(), String> {
    let Some(rev) = spec.revision else { return Ok(()) };
    let url = format!("{endpoint}/api/models/{}/revision/{rev}?blobs=true", spec.repo);
    let resp = http::send_cancellable(http::Request::get(url), cancel).map_err(|e| e.to_string())?;
    if !resp.is_success() {
        return Err(format!("The model listing failed (HTTP {}).", resp.status));
    }
    let listing: Listing = serde_json::from_slice(&resp.body).map_err(|e| format!("The model listing is unreadable: {e}"))?;
    let mismatch = |what: &str| Err(format!("The model listing does not match the pinned catalog ({what})."));
    if listing.sha.as_deref() != Some(rev) {
        return mismatch("revision");
    }
    let files = kit_llm::hub::filter_files(listing.siblings);
    if files.len() != spec.files.len() {
        return mismatch("file list");
    }
    for f in spec.files {
        let Some(l) = files.iter().find(|l| l.rfilename == f.name) else { return mismatch(f.name) };
        let sha = l.lfs.as_ref().map(|x| x.sha256.as_str());
        if l.size != Some(f.size as i64) || f.sha256.is_some_and(|s| !sha.is_some_and(|h| h.eq_ignore_ascii_case(s))) {
            return mismatch(f.name);
        }
    }
    Ok(())
}

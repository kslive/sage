//! `TranscriptionService` (`TranscriptionService.swift:33-759`, ported from ember-rs `ember-asr`):
//! downloads local speech models and transcribes 16 kHz samples into timed segments.
//!
//! Swift's `@MainActor` class becomes a `Clone + Send + Sync` handle whose state sits behind one
//! mutex; `async` methods become blocking calls (call them off the main thread); `@Published`
//! changes are delivered through [`TranscriptionService::set_listener`].
//!
//! Everything app-specific is injected: model folders ([`ModelLocations`]), the TinyASR helper
//! ([`TinyAsrHelper`]), the selected model id and recognition languages (call parameters). The
//! crate reads no preferences.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::Duration;

use kit_platform::http::{self, CancelToken, HttpError};

use crate::audio_file::load_samples_16k;
use crate::cancel::Cancel;
use crate::catalog::{
    AsrError, DownloadProgress, GigaAMFiles, ModelDownloadState, TranscriptionCatalog, TranscriptionEngine,
};
use crate::giga::{GigaBox, transcribe_giga};
use crate::native_work::{self, NativeWork};
use crate::segment::{TranscriptSegment, uuid_string};
use crate::tinyasr::{self, TinyASRError, TinyAsrHelper};
use crate::tinyasr_live::TinyASRLiveStream;

/// `TranscriptionStatus` (Swift's Whisper-only `.transcribing` is gone).
#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptionStatus {
    Idle,
    Loading,
    Ready,
    Error(AsrError),
}

/// `@Published` change notifications. Each carries the full new value.
#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptionEvent {
    Status(TranscriptionStatus),
    /// Per-model download state, keyed by catalog id.
    States(HashMap<String, ModelDownloadState>),
}

pub type Listener = Arc<dyn Fn(TranscriptionEvent) + Send + Sync>;

/// Where model folders live: `<root>/models/{gigaam,tinyasr}/<id>`. The app passes its own
/// Application Support directory (or any other root: tests, lab runs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelLocations {
    root: PathBuf,
}

impl ModelLocations {
    pub fn rooted(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The root the layout hangs off.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Engine-aware on-disk location of a catalog model (`modelDir(_:)`); `None` outside the catalog.
    pub fn model_dir(&self, variant: &str) -> Option<PathBuf> {
        let engine = TranscriptionCatalog::engine(variant)?;
        let models = self.root.join("models");
        Some(match engine {
            TranscriptionEngine::GigaAM => models.join("gigaam").join(variant),
            TranscriptionEngine::TinyASR => models.join("tinyasr").join(variant),
        })
    }
}

/// Everything the service needs from the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsrConfig {
    pub locations: ModelLocations,
    /// TinyASR command-line helper (download URL, installed name, pins). Kit has no default;
    /// [`TinyAsrHelper::EMBER_V1_7_1`] is available as an explicit choice.
    pub tinyasr_helper: TinyAsrHelper,
    /// Test seam: when set, every model file (GigaAM files, TinyASR weights + helper) is fetched from
    /// `{download_base}/{file name}` instead of HuggingFace/GitHub (a local mock server); pins are
    /// unchanged. Production passes `None`.
    pub download_base: Option<String>,
}

/// Which kind of decode a [`TranscriptionService::transcribe_samples`] call is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    /// Incremental decode while capturing: TinyASR beam 1; never aborted.
    Live,
    /// Final decode of a finished capture: TinyASR beam 4; ignores [`TranscriptionService::request_abort`].
    Final,
    /// Final decode that honors [`TranscriptionService::request_abort`] (GigaAM stops between
    /// chunks, the TinyASR helper is terminated). TinyASR beam 4.
    FinalInterruptible,
}

impl Pass {
    fn beam(self) -> i32 {
        if self == Pass::Live { 1 } else { 4 }
    }
}

/// Completion signal of a background task (`await task.value`).
#[derive(Clone, Default)]
struct Done(Arc<(Mutex<bool>, Condvar)>);

impl Done {
    fn signal(&self) {
        *self.0.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.0.1.notify_all();
    }

    fn wait(&self) {
        let mut done = self.0.0.lock().unwrap_or_else(|e| e.into_inner());
        while !*done {
            done = self.0.1.wait(done).unwrap_or_else(|e| e.into_inner());
        }
    }
}

enum Engine {
    None,
    Giga(Arc<GigaBox>),
    Tiny(PathBuf),
}

struct Loading {
    model: String,
    request: u64,
    cancel: Cancel,
    done: Done,
}

/// Transfer progress shared between a download thread and its UI poll. Deliberate fix (Ember
/// PLAN.md §9): Swift polls only the model folder, which a file reaches when it is COMPLETE (it is
/// transferred into a temp file and TinyASR stages in `.partial-*`), so the bar froze for the
/// whole transfer of a large file.
#[derive(Default)]
struct TransferProgress {
    /// Bytes of finished files that are not in the polled folder yet (TinyASR stages elsewhere).
    completed: AtomicU64,
    /// Bytes written so far for the file in flight.
    in_flight: AtomicU64,
}

impl TransferProgress {
    fn set_in_flight(&self, bytes: u64) {
        self.in_flight.store(bytes, Ordering::Relaxed);
    }
}

#[derive(Clone)]
struct DownloadTask {
    id: u64,
    /// `Task.cancel()` — also cancels the in-flight HTTP transfer.
    cancel: CancelToken,
    done: Done,
}

struct State {
    status: TranscriptionStatus,
    states: HashMap<String, ModelDownloadState>,
    engine: Engine,
    loaded_model: Option<String>,
    loading: Option<Loading>,
    tasks: HashMap<String, DownloadTask>,
    next_id: u64,
}

impl State {
    fn is_ready(&self) -> bool {
        !matches!(self.engine, Engine::None)
    }

    /// `kit = nil; giga = nil; tinyDirectory = nil; loadedModel = nil`.
    fn drop_engines(&mut self) {
        self.engine = Engine::None;
        self.loaded_model = None;
    }
}

struct Inner {
    config: AsrConfig,
    state: Mutex<State>,
    listener: RwLock<Option<Listener>>,
    abort_requested: AtomicBool,
}

/// Guard that publishes `status` / `states` changes when a mutation ends (still under the lock, so
/// events arrive in mutation order).
struct Mutation<'a> {
    inner: &'a Inner,
    guard: MutexGuard<'a, State>,
    before_status: TranscriptionStatus,
    before_states: HashMap<String, ModelDownloadState>,
}

impl std::ops::Deref for Mutation<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        &self.guard
    }
}

impl std::ops::DerefMut for Mutation<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.guard
    }
}

impl Drop for Mutation<'_> {
    fn drop(&mut self) {
        let listener = self.inner.listener.read().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(listener) = listener else { return };
        if self.guard.status != self.before_status {
            listener(TranscriptionEvent::Status(self.guard.status.clone()));
        }
        if self.guard.states != self.before_states {
            listener(TranscriptionEvent::States(self.guard.states.clone()));
        }
    }
}

/// `URLError(.badServerResponse).localizedDescription`.
const BAD_SERVER_RESPONSE: &str = "The operation couldn’t be completed. (NSURLErrorDomain error -1011.)";

/// Swift `localizedDescription` of a failed `URLSession.download`.
fn http_error_message(e: &HttpError) -> String {
    match e {
        HttpError::Status(_) => BAD_SERVER_RESPONSE.into(),
        HttpError::Cancelled => "cancelled".into(),
        HttpError::Network { message, .. } => message.clone(),
        HttpError::Io(m) | HttpError::Url(m) => m.clone(),
    }
}

/// Moves a finished download into place (`FileManager.moveItem`), copying across volumes.
fn move_item(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            if fs::symlink_metadata(from)?.is_dir() {
                return Err(e);
            }
            fs::copy(from, to)?;
            fs::remove_file(from)
        }
        Err(e) => Err(e),
    }
}

/// Downloads local speech models and transcribes 16 kHz samples into timed segments.
#[derive(Clone)]
pub struct TranscriptionService {
    inner: Arc<Inner>,
}

impl TranscriptionService {
    /// `init()`: scans disk. When `selected_model` (the app's persisted choice) is TinyASR, it can
    /// run here and its weights are cached, starts the TinyASR "download" right away — that
    /// upgrades an outdated helper binary and reuses the sha-verified weights (no-op when the
    /// install is current).
    pub fn new(config: AsrConfig, selected_model: Option<&str>) -> Self {
        let service = TranscriptionService {
            inner: Arc::new(Inner {
                config,
                state: Mutex::new(State {
                    status: TranscriptionStatus::Idle,
                    states: HashMap::new(),
                    engine: Engine::None,
                    loaded_model: None,
                    loading: None,
                    tasks: HashMap::new(),
                    next_id: 0,
                }),
                listener: RwLock::new(None),
                abort_requested: AtomicBool::new(false),
            }),
        };
        service.refresh_states();
        let tiny_id = TranscriptionCatalog::TINY_ASR_ID;
        if selected_model == Some(tiny_id)
            && TranscriptionCatalog::is_available(tiny_id)
            && service.model_dir(tiny_id).is_some_and(|d| tinyasr::has_cached_weights(&d))
        {
            service.start_download(tiny_id);
        }
        service
    }

    /// Receives `status` / `states` changes. Called on the mutating thread while the service lock
    /// is held: the listener must not call back into the service synchronously (hop to the main
    /// thread with `run_on_main` and read the payload / getters there).
    pub fn set_listener(&self, listener: Listener) {
        *self.inner.listener.write().unwrap_or_else(|e| e.into_inner()) = Some(listener);
    }

    fn lock(&self) -> Mutation<'_> {
        let guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let (status, states) = (guard.status.clone(), guard.states.clone());
        Mutation { inner: &self.inner, guard, before_status: status, before_states: states }
    }

    fn model_dir(&self, variant: &str) -> Option<PathBuf> {
        self.inner.config.locations.model_dir(variant)
    }

    fn helper(&self) -> &TinyAsrHelper {
        &self.inner.config.tinyasr_helper
    }

    fn download_base(&self) -> Option<&str> {
        self.inner.config.download_base.as_deref()
    }

    pub fn config(&self) -> &AsrConfig {
        &self.inner.config
    }

    pub fn locations(&self) -> &ModelLocations {
        &self.inner.config.locations
    }

    pub fn status(&self) -> TranscriptionStatus {
        self.lock().status.clone()
    }

    /// Per-model download state (keyed by catalog id). Drives the UI.
    pub fn states(&self) -> HashMap<String, ModelDownloadState> {
        self.lock().states.clone()
    }

    pub fn is_ready(&self) -> bool {
        self.lock().is_ready()
    }

    /// The loaded catalog model, if any.
    pub fn loaded_model(&self) -> Option<String> {
        self.lock().loaded_model.clone()
    }

    /// Re-scans disk and updates `states` for every catalog model not currently downloading.
    pub fn refresh_states(&self) {
        let mut s = self.lock();
        for m in TranscriptionCatalog::ALL {
            if matches!(s.states.get(m.id), Some(ModelDownloadState::Downloading(_))) {
                continue;
            }
            let state = if self.is_downloaded(m.id) { ModelDownloadState::Ready } else { ModelDownloadState::Absent };
            s.states.insert(m.id.to_string(), state);
        }
    }

    /// Presence check per engine (`isDownloaded(_:)`, `:85-100`).
    pub fn is_downloaded(&self, variant: &str) -> bool {
        let (Some(engine), Some(dir)) = (TranscriptionCatalog::engine(variant), self.model_dir(variant)) else {
            return false;
        };
        match engine {
            TranscriptionEngine::TinyASR => tinyasr::installed(&dir, self.helper()),
            TranscriptionEngine::GigaAM => GigaAMFiles::NAMES.iter().all(|n| dir.join(n).exists()),
        }
    }

    /// Any download task running.
    pub fn is_downloading(&self) -> bool {
        self.lock().tasks.values().any(|t| !t.cancel.is_cancelled())
    }

    /// Starts a cancellable background download (`startDownload(_:)`, `:109-117`). TinyASR on an
    /// Intel Mac → `states[id] = Failed(NeedsAppleSilicon)`, nothing is downloaded.
    pub fn start_download(&self, variant: &str) {
        let mut s = self.lock();
        if s.tasks.contains_key(variant) {
            return;
        }
        let Some(spec) = TranscriptionCatalog::spec(variant) else {
            crate::diag::log().error(&format!("start_download: {variant} is not a catalog model"));
            return;
        };
        if !TranscriptionCatalog::is_available(variant) {
            s.states.insert(variant.to_string(), ModelDownloadState::Failed(AsrError::NeedsAppleSilicon));
            return;
        }
        if self.is_downloaded(variant) {
            s.states.insert(variant.to_string(), ModelDownloadState::Ready);
            return;
        }
        let start = DownloadProgress { done_bytes: 0, total_bytes: spec.size_bytes() };
        s.states.insert(variant.to_string(), ModelDownloadState::Downloading(start));
        let id = s.next_id;
        s.next_id += 1;
        let task = DownloadTask { id, cancel: CancelToken::new(), done: Done::default() };
        s.tasks.insert(variant.to_string(), task.clone());
        drop(s);
        let service = self.clone();
        let variant = variant.to_string();
        std::thread::Builder::new()
            .name(format!("kit-asr-download-{variant}"))
            .spawn(move || {
                service.run_download(&variant, &task.cancel);
                if !task.cancel.is_cancelled() {
                    let mut s = service.lock();
                    if s.tasks.get(&variant).is_some_and(|t| t.id == task.id) {
                        s.tasks.remove(&variant);
                    }
                }
                task.done.signal();
            })
            .expect("spawn download thread");
    }

    /// Cancels a download; non-TinyASR models lose their (partial) directory.
    pub fn cancel_download(&self, variant: &str) {
        let mut s = self.lock();
        if let Some(t) = s.tasks.remove(variant) {
            t.cancel.cancel();
        }
        if TranscriptionCatalog::engine(variant) == Some(TranscriptionEngine::GigaAM)
            && let Some(dir) = self.model_dir(variant)
        {
            let _ = fs::remove_dir_all(dir);
        }
        let state = if self.is_downloaded(variant) { ModelDownloadState::Ready } else { ModelDownloadState::Absent };
        s.states.insert(variant.to_string(), state);
    }

    pub fn cancel_all_downloads(&self) {
        let mut s = self.lock();
        let tasks: Vec<(String, DownloadTask)> = s.tasks.drain().collect();
        for (id, t) in tasks {
            t.cancel.cancel();
            if TranscriptionCatalog::engine(&id) == Some(TranscriptionEngine::GigaAM)
                && let Some(dir) = self.model_dir(&id)
            {
                let _ = fs::remove_dir_all(dir);
            }
            let state = if self.is_downloaded(&id) { ModelDownloadState::Ready } else { ModelDownloadState::Absent };
            s.states.insert(id, state);
        }
    }

    /// `runDownload(_:)` (`:139-170`), with byte-accurate progress during each transfer.
    fn run_download(&self, variant: &str, cancel: &CancelToken) {
        let expected = TranscriptionCatalog::spec(variant).map_or(1, |s| s.size_bytes());
        let (Some(engine), Some(dir)) = (TranscriptionCatalog::engine(variant), self.model_dir(variant)) else {
            return;
        };
        let progress = Arc::new(TransferProgress::default());
        let poll = Cancel::new();
        {
            let (service, dir, variant, stop, progress) = (self.clone(), dir.clone(), variant.to_string(), poll.clone(), progress.clone());
            std::thread::spawn(move || {
                let mut shown = 0u64;
                while stop.sleep(Duration::from_millis(500)) {
                    let on_disk = if engine == TranscriptionEngine::TinyASR {
                        progress.completed.load(Ordering::Relaxed)
                    } else {
                        kit_platform::paths::dir_size(&dir)
                    };
                    // Never step back: a finished file leaves `in_flight` a moment before it lands.
                    shown = shown.max(on_disk + progress.in_flight.load(Ordering::Relaxed));
                    let current = DownloadProgress { done_bytes: shown, total_bytes: expected.max(shown) };
                    let mut s = service.lock();
                    if matches!(s.states.get(&variant), Some(ModelDownloadState::Downloading(_))) {
                        s.states.insert(variant.clone(), ModelDownloadState::Downloading(current));
                    }
                }
            });
        }
        let result = match engine {
            TranscriptionEngine::GigaAM => download_giga_files(&dir, self.download_base(), cancel, &progress),
            TranscriptionEngine::TinyASR => self.download_tiny_files(&dir, cancel, &progress),
        };
        poll.cancel();
        if cancel.is_cancelled() {
            return;
        }
        let mut s = self.lock();
        // Re-check under the lock: a cancel_download racing the end must win (Swift: main actor).
        if cancel.is_cancelled() {
            return;
        }
        let state = match result {
            _ if self.is_downloaded(variant) => ModelDownloadState::Ready,
            Ok(()) => ModelDownloadState::Failed(AsrError::Incomplete),
            Err(message) => ModelDownloadState::Failed(AsrError::Download(message)),
        };
        s.states.insert(variant.to_string(), state);
    }

    /// Stages and verifies every TinyASR file before making the model visible (`:190-220`).
    fn download_tiny_files(&self, dir: &Path, cancel: &CancelToken, progress: &TransferProgress) -> Result<(), String> {
        const CANCELLED: &str = "cancelled";
        let parent = dir.parent().unwrap_or(dir);
        let stage = parent.join(format!(".partial-{}", uuid_string()));
        fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(stage.clone());
        let mut completed_bytes: u64 = 0;
        for asset in tinyasr::assets(self.helper()) {
            if cancel.is_cancelled() {
                return Err(CANCELLED.into());
            }
            let reused = tinyasr::reuse_verified(&asset, dir, &stage).map_err(|e| e.to_string())?;
            if cancel.is_cancelled() {
                return Err(CANCELLED.into());
            }
            if reused {
                continue;
            }
            let url = download_url(self.download_base(), &asset.url);
            let result = http::download(&url, &[], &|written, _| progress.set_in_flight(written), cancel);
            progress.set_in_flight(0);
            let tmp = result.map_err(|e| http_error_message(&e))?;
            struct RemoveFile(PathBuf);
            impl Drop for RemoveFile {
                fn drop(&mut self) {
                    let _ = fs::remove_file(&self.0);
                }
            }
            let _tmp = RemoveFile(tmp.clone());
            if cancel.is_cancelled() {
                return Err(CANCELLED.into());
            }
            let file_size = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
            tinyasr::prepare(&asset, &tmp, &stage).map_err(|e| e.to_string())?;
            if cancel.is_cancelled() {
                return Err(CANCELLED.into());
            }
            completed_bytes += file_size;
            progress.completed.store(completed_bytes, Ordering::Relaxed);
        }
        if cancel.is_cancelled() {
            return Err(CANCELLED.into());
        }
        if dir.exists() {
            fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
        }
        fs::rename(&stage, dir).map_err(|e| e.to_string())
    }

    /// Cancels a download, removes the model folder and unloads it if loaded (`:222-238`).
    pub fn delete(&self, variant: &str) {
        self.cancel_download(variant);
        if let Some(dir) = self.model_dir(variant) {
            let _ = fs::remove_dir_all(dir);
        }
        let mut s = self.lock();
        s.states.insert(variant.to_string(), ModelDownloadState::Absent);
        if s.loading.as_ref().is_some_and(|l| l.model == variant) {
            if let Some(l) = s.loading.take() {
                l.cancel.cancel();
            }
            s.status = if s.is_ready() { TranscriptionStatus::Ready } else { TranscriptionStatus::Idle };
        }
        if s.loaded_model.as_deref() == Some(variant) {
            s.drop_engines();
            s.status = TranscriptionStatus::Idle;
        }
    }

    /// Loads (downloading on first use) the given catalog model on its engine. Blocks until the
    /// load finishes or is superseded (`ensureLoaded(model:)`, `:241-261`).
    pub fn ensure_loaded(&self, model: &str) {
        let mut s = self.lock();
        if let Some(loading) = &s.loading
            && loading.model == model
        {
            let done = loading.done.clone();
            drop(s);
            done.wait();
            return;
        }
        if let Some(l) = s.loading.take() {
            l.cancel.cancel();
        }
        if s.loaded_model.as_deref() == Some(model) && s.is_ready() {
            s.status = TranscriptionStatus::Ready;
            return;
        }
        s.status = TranscriptionStatus::Loading;
        let request = s.next_id;
        s.next_id += 1;
        let (cancel, done) = (Cancel::new(), Done::default());
        s.loading = Some(Loading { model: model.to_string(), request, cancel: cancel.clone(), done: done.clone() });
        drop(s);
        self.load_model(model, &cancel);
        let mut s = self.lock();
        if s.loading.as_ref().is_some_and(|l| l.request == request) {
            s.loading = None;
        }
        let (status, ready) = (s.status.clone(), s.is_ready());
        drop(s);
        crate::diag::log().notice(&format!("ensure_loaded model={model} status={status:?} ready={ready}"));
        done.signal();
    }

    fn load_model(&self, model: &str, cancel: &Cancel) {
        let (Some(engine), Some(dir)) = (TranscriptionCatalog::engine(model), self.model_dir(model)) else {
            let mut s = self.lock();
            if !cancel.is_cancelled() {
                s.drop_engines();
                s.status = TranscriptionStatus::Error(AsrError::UnknownModel(model.to_string()));
            }
            return;
        };
        if !TranscriptionCatalog::is_available(model) {
            // TinyASR on an Intel Mac (its helper is arm64-only): a typed error, no download.
            let mut s = self.lock();
            if !cancel.is_cancelled() {
                s.drop_engines();
                s.status = TranscriptionStatus::Error(AsrError::NeedsAppleSilicon);
            }
            return;
        }
        match engine {
            TranscriptionEngine::GigaAM => self.ensure_giga_loaded(model, &dir, cancel),
            TranscriptionEngine::TinyASR => self.ensure_tiny_loaded(model, &dir, cancel),
        }
    }

    fn ensure_tiny_loaded(&self, model: &str, dir: &Path, cancel: &Cancel) {
        if !self.is_downloaded(model) {
            self.start_download(model);
            let task = self.lock().tasks.get(model).cloned();
            if let Some(task) = task {
                task.done.wait();
            }
        }
        if cancel.is_cancelled() {
            return;
        }
        let mut s = self.lock();
        if cancel.is_cancelled() {
            return;
        }
        if !self.is_downloaded(model) {
            s.drop_engines();
            s.status = match s.states.get(model) {
                Some(ModelDownloadState::Failed(e)) => TranscriptionStatus::Error(e.clone()),
                _ => TranscriptionStatus::Idle,
            };
            return;
        }
        s.engine = Engine::Tiny(dir.to_path_buf());
        s.loaded_model = Some(model.to_string());
        s.states.insert(model.to_string(), ModelDownloadState::Ready);
        s.status = TranscriptionStatus::Ready;
    }

    /// Builds the sherpa-onnx recognizer (downloads the files first when missing, `:322-371`).
    fn ensure_giga_loaded(&self, model: &str, dir: &Path, cancel: &Cancel) {
        if !self.is_downloaded(model) {
            let http_cancel = CancelToken::new();
            let _handler = {
                let c = http_cancel.clone();
                cancel.on_cancel(move || c.cancel())
            };
            if let Err(message) = download_giga_files(dir, self.download_base(), &http_cancel, &TransferProgress::default()) {
                if cancel.is_cancelled() {
                    return;
                }
                let mut s = self.lock();
                if cancel.is_cancelled() {
                    return;
                }
                s.drop_engines();
                s.status = TranscriptionStatus::Error(AsrError::Download(message));
                return;
            }
        }
        if cancel.is_cancelled() {
            return;
        }
        let gbox = GigaBox::load(dir);
        if cancel.is_cancelled() {
            return;
        }
        let mut s = self.lock();
        if cancel.is_cancelled() {
            return;
        }
        match gbox {
            Some(gbox) => {
                s.engine = Engine::Giga(Arc::new(gbox));
                s.loaded_model = Some(model.to_string());
                s.states.insert(model.to_string(), ModelDownloadState::Ready);
                s.status = TranscriptionStatus::Ready;
            }
            None => {
                s.drop_engines();
                s.status = TranscriptionStatus::Error(AsrError::GigaLoadFailed);
            }
        }
    }

    /// Deferred-processing interrupt: [`Pass::FinalInterruptible`] decodes stop mid-flight —
    /// GigaAM between chunks, TinyASR by terminating the helper. Other passes never honor it.
    /// Cleared explicitly at job start.
    pub fn abort_requested(&self) -> bool {
        self.inner.abort_requested.load(Ordering::SeqCst)
    }

    pub fn request_abort(&self) {
        self.inner.abort_requested.store(true, Ordering::SeqCst);
    }

    pub fn clear_abort(&self) {
        self.inner.abort_requested.store(false, Ordering::SeqCst);
    }

    /// Native decodes (sherpa-onnx / TinyASR helper) in flight. Quit must wait for false.
    pub fn has_in_flight_work() -> bool {
        native_work::has_in_flight_work()
    }

    /// Frees the loaded model (`:418-427`).
    pub fn unload(&self) {
        let mut s = self.lock();
        if let Some(l) = s.loading.take() {
            l.cancel.cancel();
        }
        s.drop_engines();
        s.status = TranscriptionStatus::Idle;
    }

    fn engine_snapshot(&self) -> Engine {
        match &self.lock().engine {
            Engine::None => Engine::None,
            Engine::Giga(g) => Engine::Giga(g.clone()),
            Engine::Tiny(d) => Engine::Tiny(d.clone()),
        }
    }

    fn abort_check(&self, pass: Pass) -> impl Fn() -> bool + Sync + '_ {
        move || pass == Pass::FinalInterruptible && self.abort_requested()
    }

    /// Transcribes 16 kHz mono samples with the loaded model; does not change `status` except on
    /// a TinyASR helper failure (`status = Error(TinyASR(…))`, empty result). `language` = TinyASR
    /// recognition language code (`en`/`ru`/`uk`; `None` or anything else = auto-detect); GigaAM
    /// is Russian-only and ignores it. No model loaded → empty.
    pub fn transcribe_samples(&self, samples: &[f32], language: Option<&str>, pass: Pass) -> Vec<TranscriptSegment> {
        if samples.is_empty() {
            return Vec::new();
        }
        let engine = self.engine_snapshot();
        if matches!(engine, Engine::None) {
            crate::diag::log().error(&format!("transcribe_samples: no model loaded ({} samples dropped)", samples.len()));
        }
        match engine {
            Engine::Tiny(dir) => self.transcribe_tiny(samples, language, &dir, pass),
            Engine::Giga(gbox) => transcribe_giga(&gbox, samples, &self.abort_check(pass)),
            Engine::None => Vec::new(),
        }
    }

    /// Opens a TinyASR live stream (beam 1); `Ok(None)` when TinyASR is not the loaded engine.
    /// `language` as in [`transcribe_samples`](Self::transcribe_samples); `start_language` = the
    /// auto-detect starting guess (the app's UI language code; unsupported → `en`).
    pub fn make_tinyasr_live_stream(
        &self,
        language: Option<&str>,
        start_language: &str,
    ) -> Result<Option<TinyASRLiveStream>, TinyASRError> {
        let Engine::Tiny(dir) = self.engine_snapshot() else { return Ok(None) };
        tinyasr::live_stream(&dir, self.helper(), language, start_language).map(Some)
    }

    fn transcribe_tiny(&self, samples: &[f32], language: Option<&str>, dir: &Path, pass: Pass) -> Vec<TranscriptSegment> {
        let _work = NativeWork::begin();
        let beam = pass.beam();
        let should_abort = self.abort_check(pass);
        let log = crate::diag::log();
        let started = std::time::Instant::now();
        log.notice(&format!(
            "tinyasr file: {} samples ({:.1}s) peak={:.4} beam={beam} language={language:?} pass={pass:?} abort={}",
            samples.len(),
            samples.len() as f64 / 16000.0,
            crate::diag::peak(samples),
            self.abort_requested()
        ));
        match tinyasr::transcribe(samples, language, dir, self.helper(), beam, &should_abort) {
            Ok(segments) => {
                log.notice(&format!(
                    "tinyasr file: {} segs in {:.2}s (abort={})",
                    segments.len(),
                    started.elapsed().as_secs_f64(),
                    self.abort_requested()
                ));
                Self::collapse_repeats(segments)
            }
            Err(TinyASRError::Cancelled) => {
                log.notice("tinyasr file: cancelled");
                Vec::new()
            }
            Err(e) => {
                log.error(&format!("tinyasr file failed: {e}"));
                let mut s = self.lock();
                if matches!(&s.engine, Engine::Tiny(d) if d == dir) {
                    s.status = TranscriptionStatus::Error(AsrError::TinyASR(e.to_string()));
                }
                Vec::new()
            }
        }
    }

    /// Transcribes an audio file (any AVAudioFile format, resampled to 16 kHz mono) as a
    /// [`Pass::Final`] decode (`:723-758`).
    pub fn transcribe_url(&self, url: &Path, language: Option<&str>) -> Vec<TranscriptSegment> {
        match self.engine_snapshot() {
            Engine::Tiny(dir) => {
                let samples = load_samples_16k(url);
                crate::diag::log().notice(&format!(
                    "transcribe_url: {} → {} samples",
                    url.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default(),
                    samples.len()
                ));
                self.transcribe_tiny(&samples, language, &dir, Pass::Final)
            }
            Engine::Giga(gbox) => {
                let samples = load_samples_16k(url);
                transcribe_giga(&gbox, &samples, &|| false)
            }
            Engine::None => Vec::new(),
        }
    }
}

/// `url`, or `{base}/{its file name}` under the [`AsrConfig::download_base`] test seam.
fn download_url(base: Option<&str>, url: &str) -> String {
    match base {
        Some(b) => format!("{}/{}", b.trim_end_matches('/'), url.rsplit('/').next().unwrap_or(url)),
        None => url.to_owned(),
    }
}

/// Plain sequential HuggingFace downloads of the GigaAM files; present files are skipped
/// (`downloadGigaFiles(to:)`, `:174-187`).
fn download_giga_files(dir: &Path, base: Option<&str>, cancel: &CancelToken, progress: &TransferProgress) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    for name in GigaAMFiles::NAMES {
        let dest = dir.join(name);
        if dest.exists() {
            continue;
        }
        if cancel.is_cancelled() {
            return Err("cancelled".into());
        }
        let url = download_url(base, &GigaAMFiles::url(name));
        let result = http::download(&url, &[], &|written, _| progress.set_in_flight(written), cancel);
        progress.set_in_flight(0);
        let tmp = result.map_err(|e| http_error_message(&e))?;
        let _ = fs::remove_file(&dest);
        move_item(&tmp, &dest).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(root: &Path) -> AsrConfig {
        AsrConfig { locations: ModelLocations::rooted(root), tinyasr_helper: TinyAsrHelper::EMBER_V1_7_1, download_base: None }
    }

    fn temp_root() -> PathBuf {
        std::env::temp_dir().join(format!("kit-asr-svc-{}", uuid_string()))
    }

    #[test]
    fn rooted_locations_layout() {
        let l = ModelLocations::rooted("/r");
        assert_eq!(l.model_dir("gigaam-v3-rnnt").as_deref(), Some(Path::new("/r/models/gigaam/gigaam-v3-rnnt")));
        assert_eq!(l.model_dir("tinyasr-en-ru-uk").as_deref(), Some(Path::new("/r/models/tinyasr/tinyasr-en-ru-uk")));
        assert_eq!(l.model_dir("openai_whisper-small"), None);
        assert_eq!(l.root(), Path::new("/r"));
    }

    #[test]
    fn pass_beams() {
        assert_eq!(Pass::Live.beam(), 1);
        assert_eq!(Pass::Final.beam(), 4);
        assert_eq!(Pass::FinalInterruptible.beam(), 4);
    }

    #[test]
    fn fresh_root_is_absent_and_writes_nothing() {
        let root = temp_root();
        let service = TranscriptionService::new(config(&root), Some(TranscriptionCatalog::TINY_ASR_ID));
        assert!(!service.is_downloading(), "no cached weights → no upgrade download");
        let states = service.states();
        assert_eq!(states.len(), TranscriptionCatalog::ALL.len());
        assert!(states.values().all(|s| *s == ModelDownloadState::Absent));
        assert!(service.transcribe_samples(&[0.1; 1600], Some("ru"), Pass::Final).is_empty());
        assert!(service.make_tinyasr_live_stream(None, "en").unwrap().is_none());
        assert!(!root.exists());
    }

    #[test]
    fn non_catalog_ids_are_inert() {
        let root = temp_root();
        let service = TranscriptionService::new(config(&root), Some("openai_whisper-small"));
        assert!(!service.is_downloaded("openai_whisper-small"));
        service.start_download("openai_whisper-small");
        assert!(!service.is_downloading());
        service.cancel_download("openai_whisper-small");
        service.ensure_loaded("openai_whisper-small");
        assert_eq!(service.status(), TranscriptionStatus::Error(AsrError::UnknownModel("openai_whisper-small".into())));
        assert!(!service.is_ready());
        assert!(!root.exists());
    }

    /// Intel Mac with TinyASR selected: no download is started and loading fails with the typed
    /// `NeedsAppleSilicon` error instead of a helper launch error. GigaAM is untouched.
    #[test]
    fn tinyasr_on_intel_fails_clearly_without_downloading() {
        let root = temp_root();
        kit_platform::hw::with_apple_silicon(false, || {
            let tiny = TranscriptionCatalog::TINY_ASR_ID;
            let service = TranscriptionService::new(config(&root), Some(tiny));
            assert!(!service.is_downloading(), "no TinyASR download on Intel");
            service.start_download(tiny);
            assert!(!service.is_downloading());
            assert_eq!(service.states().get(tiny), Some(&ModelDownloadState::Failed(AsrError::NeedsAppleSilicon)));
            service.ensure_loaded(tiny);
            assert_eq!(service.status(), TranscriptionStatus::Error(AsrError::NeedsAppleSilicon));
            assert!(!service.is_ready());
            assert_eq!(service.states().get(TranscriptionCatalog::GIGAAM_ID), Some(&ModelDownloadState::Absent));
            assert!(!root.exists(), "nothing written");
        });
    }

    #[test]
    fn listener_sees_state_changes() {
        let root = temp_root();
        let service = TranscriptionService::new(config(&root), None);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        service.set_listener(Arc::new(move |e| sink.lock().unwrap().push(e)));
        kit_platform::hw::with_apple_silicon(false, || service.start_download(TranscriptionCatalog::TINY_ASR_ID));
        let events = seen.lock().unwrap().clone();
        assert!(matches!(events.as_slice(), [TranscriptionEvent::States(s)]
            if s.get(TranscriptionCatalog::TINY_ASR_ID) == Some(&ModelDownloadState::Failed(AsrError::NeedsAppleSilicon))));
        assert!(!root.exists());
    }
}

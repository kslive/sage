//! Phase state machine — port of `Services/Updater/Sources/UpdaterService.swift` (via
//! ember-updater; keys, notification title and the install-destination bundle id now come from
//! [`UpdaterConfig`]).
//!
//! Swift's `@MainActor ObservableObject` becomes a `Clone + Send + Sync` handle: state lives
//! behind a mutex, network/staging work runs on worker threads, and every `@Published`
//! change is delivered through the event callback (the app hops to main itself).

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, SystemTime};

use kit_platform::http::CancelToken;

use crate::config::UpdaterConfig;
use crate::engine::{self, UpdateEngine};
use crate::host::UpdaterHost;
use crate::logic::{UpdateChannel, UpdateError, UpdateLogic, UpdateRelease, UpdaterPhase, WhatsNewPlan};

/// "What's new" payload of the version the user just updated INTO: its release body, or the
/// built-in 2.0 showcase (`showcase`, empty `body`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WhatsNew {
    pub version: String,
    pub body: String,
    pub showcase: bool,
}

/// `@Published` changes.
#[derive(Clone, Debug, PartialEq)]
pub enum UpdaterEvent {
    Phase(UpdaterPhase),
    WhatsNew(Option<WhatsNew>),
    AutoUpdate(bool),
}

pub type EventSink = Arc<dyn Fn(UpdaterEvent) + Send + Sync>;

/// Timings (Swift constants by default = Ember 1.7.1: 30-min throttle and timer, forced check 1.5 s after launch).
/// Sage 1.x cadence: [`UpdaterTimings::sage_1x`].
#[derive(Clone, Copy, Debug)]
pub struct UpdaterTimings {
    /// Throttle of [`UpdaterService::check_in_background`] (focus, timer, Settings): 30 min (`UpdaterService.swift:35`).
    pub background_interval: Duration,
    /// Period of the repeating timer that calls [`UpdaterService::check_in_background`]: 30 min (Ember, = throttle).
    pub poll_interval: Duration,
    /// Delay of the launch check: 1.5 s (`UpdaterService.swift:55`).
    pub cold_launch_delay: Duration,
    /// `true`: the launch check bypasses the throttle (Ember 1.7.1, `check(silent: true)`); `false`: it goes through
    /// it (Sage 1.x: throttled `checkInBackground()` from the main shell's `.task`).
    pub cold_launch_forced: bool,
}

impl Default for UpdaterTimings {
    fn default() -> Self {
        Self {
            background_interval: Duration::from_secs(30 * 60),
            poll_interval: Duration::from_secs(30 * 60),
            cold_launch_delay: Duration::from_millis(1500),
            cold_launch_forced: true,
        }
    }
}

impl UpdaterTimings {
    /// Sage 1.x (`UpdaterViewModel.swift:32` 6 h throttle, `RootView.swift:543-552` 24 h poll, launch check
    /// throttled). Sage 1.x ran it only once the main shell was shown (after onboarding): the app creates the
    /// service at that point.
    pub fn sage_1x() -> Self {
        Self {
            background_interval: Duration::from_secs(6 * 3600),
            poll_interval: Duration::from_secs(24 * 3600),
            cold_launch_delay: Duration::ZERO,
            cold_launch_forced: false,
        }
    }
}

struct State {
    phase: UpdaterPhase,
    whats_new: Option<WhatsNew>,
    auto_update: bool,
    staged_app: Option<PathBuf>,
    /// Release being downloaded / staged (`UpdaterViewModel.pendingRelease`, Sage 1.1.0).
    pending_release: Option<UpdateRelease>,
    /// Last in-flight download progress of `pending_release` (honest bytes for the UI).
    progress: Option<crate::logic::UpdateProgress>,
    /// Bumped on every `task?.cancel()`; a worker whose generation is stale drops its result.
    generation: u64,
    cancel: Option<CancelToken>,
}

struct Inner {
    host: Arc<dyn UpdaterHost>,
    config: UpdaterConfig,
    engine: UpdateEngine,
    sink: EventSink,
    timings: UpdaterTimings,
    state: Mutex<State>,
}

#[derive(Clone)]
pub struct UpdaterService {
    inner: Arc<Inner>,
}

impl UpdaterService {
    /// `UpdaterService.init` (`:37-62`): reads keys, clears an applied pending update, runs
    /// `selfHeal`, starts the 30-min timer, schedules the cold-launch check and What's New.
    /// The engine is [`UpdateEngine::new`]`(&config)`. Whether to create the service at all
    /// (e.g. dev builds only with a feed override) is the app's decision.
    /// The app must forward `NSApplicationDidBecomeActive` to [`Self::did_become_active`].
    pub fn new(host: Arc<dyn UpdaterHost>, config: UpdaterConfig, timings: UpdaterTimings, sink: EventSink) -> Self {
        let keys = &config.keys;
        let auto_update = host.bool(&keys.auto_update).unwrap_or(true);
        let phase = match host.date(&keys.last_check) {
            Some(last) => UpdaterPhase::UpToDate(last),
            None => UpdaterPhase::Idle,
        };
        let current = host.current_version();
        if host.string(&keys.pending_version).as_deref() == Some(current.as_str()) {
            host.remove(&keys.pending_version);
            host.remove(&keys.pending_path);
        }
        engine::self_heal_at(&host.resolved_bundle_path());
        let engine = UpdateEngine::new(&config);
        let inner = Arc::new(Inner {
            host,
            config,
            engine,
            sink,
            timings,
            state: Mutex::new(State {
                phase,
                whats_new: None,
                auto_update,
                staged_app: None,
                pending_release: None,
                progress: None,
                generation: 0,
                cancel: None,
            }),
        });
        let svc = Self { inner };

        // Repeating timer (`.common` run-loop mode in Swift) → background check.
        let weak = Arc::downgrade(&svc.inner);
        std::thread::Builder::new()
            .name("kit-updater-timer".into())
            .spawn(move || timer_loop(weak))
            .expect("spawn updater timer");
        // Cold launch: check after the delay, past the throttle unless `cold_launch_forced` is off.
        let weak = Arc::downgrade(&svc.inner);
        let (delay, forced) = (svc.inner.timings.cold_launch_delay, svc.inner.timings.cold_launch_forced);
        std::thread::spawn(move || {
            std::thread::sleep(delay);
            if let Some(inner) = weak.upgrade() {
                let svc = UpdaterService { inner };
                if forced { svc.check(true) } else { svc.check_in_background() }
            }
        });
        let weak = Arc::downgrade(&svc.inner);
        std::thread::spawn(move || {
            if let Some(inner) = weak.upgrade() {
                UpdaterService { inner }.maybe_load_whats_new();
            }
        });
        svc
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_phase(&self, st: &mut State, phase: UpdaterPhase) {
        st.phase = phase.clone();
        (self.inner.sink)(UpdaterEvent::Phase(phase));
    }

    pub fn config(&self) -> &UpdaterConfig {
        &self.inner.config
    }

    pub fn phase(&self) -> UpdaterPhase {
        self.lock().phase.clone()
    }

    pub fn whats_new(&self) -> Option<WhatsNew> {
        self.lock().whats_new.clone()
    }

    /// The release being downloaded or ready to install (Sage 1.1.0 `UpdaterViewModel.pendingRelease`): set when a
    /// download starts and when a check finds it already staged; kept after a failure (the UI may still name it).
    pub fn pending_release(&self) -> Option<UpdateRelease> {
        self.lock().pending_release.clone()
    }

    /// Last progress of the current download (`received`/`total` bytes, `total = -1` when unknown); `None` before
    /// the first chunk. Pair with [`UpdaterPhase::Downloading`].
    pub fn download_progress(&self) -> Option<crate::logic::UpdateProgress> {
        self.lock().progress
    }

    pub fn auto_update(&self) -> bool {
        self.lock().auto_update
    }

    /// `autoUpdate didSet` → persists the Bool.
    pub fn set_auto_update(&self, v: bool) {
        let mut st = self.lock();
        st.auto_update = v;
        self.inner.host.set_bool(&self.inner.config.keys.auto_update, v);
        (self.inner.sink)(UpdaterEvent::AutoUpdate(v));
    }

    /// `CFBundleShortVersionString` (host fallback when missing).
    pub fn current_version(&self) -> String {
        self.inner.host.current_version()
    }

    pub fn last_check(&self) -> Option<SystemTime> {
        self.inner.host.date(&self.inner.config.keys.last_check)
    }

    /// One-time "What's new" (`:67-88`, [`UpdateLogic::whats_new_plan`]). Blocking (runs on a
    /// worker thread from `new`).
    fn maybe_load_whats_new(&self) {
        let host = &self.inner.host;
        let keys = &self.inner.config.keys;
        let current = host.current_version();
        let body = match UpdateLogic::whats_new_plan(
            host.bool(&keys.onboarded).unwrap_or(false),
            host.string(&keys.last_announced).as_deref(),
            &current,
        ) {
            WhatsNewPlan::MarkAnnounced => return host.set_string(&keys.last_announced, &current),
            WhatsNewPlan::Nothing => return,
            WhatsNewPlan::Showcase => None,
            WhatsNewPlan::FetchNotes => match self.inner.engine.notes(&current) {
                Ok(Some(body)) if !body.trim().is_empty() => Some(body),
                Ok(_) => return host.set_string(&keys.last_announced, &current),
                Err(_) => return, // network hiccup — retry on a future launch
            },
        };
        let wn = WhatsNew { version: current, showcase: body.is_none(), body: body.unwrap_or_default() };
        let mut st = self.lock();
        st.whats_new = Some(wn.clone());
        (self.inner.sink)(UpdaterEvent::WhatsNew(Some(wn)));
    }

    /// Button `whatsnew.ok` / backdrop tap.
    pub fn dismiss_whats_new(&self) {
        self.inner.host.set_string(&self.inner.config.keys.last_announced, &self.inner.host.current_version());
        let mut st = self.lock();
        st.whats_new = None;
        (self.inner.sink)(UpdaterEvent::WhatsNew(None));
    }

    /// `NSApplication.didBecomeActiveNotification` observer.
    pub fn did_become_active(&self) {
        self.check_in_background();
    }

    /// Focus/timer/window-task check, throttled to `background_interval`.
    pub fn check_in_background(&self) {
        if UpdateLogic::should_check(self.last_check(), self.inner.timings.background_interval, SystemTime::now()) {
            self.check(true);
        }
    }

    /// Settings "Check for updates" (no throttle).
    pub fn check_now(&self) {
        self.check(false);
    }

    /// Banner / Settings "Download": only in `.available`.
    pub fn update(&self) {
        let release = match &self.lock().phase {
            UpdaterPhase::Available(r) => r.clone(),
            _ => return,
        };
        self.download_and_install(release);
    }

    /// "Restart": arm the swap helper (relaunch) and terminate the app.
    pub fn restart(&self) {
        if self.prepare_for_restart() {
            self.inner.host.terminate();
        }
    }

    /// Cancels the in-flight task (`task?.cancel()`) and returns the new generation + token.
    fn new_task(st: &mut State) -> (u64, CancelToken) {
        if let Some(c) = st.cancel.take() {
            c.cancel();
        }
        st.generation += 1;
        let token = CancelToken::new();
        st.cancel = Some(token.clone());
        (st.generation, token)
    }

    fn check(&self, silent: bool) {
        let generation = {
            let mut st = self.lock();
            if matches!(st.phase, UpdaterPhase::Downloading(_) | UpdaterPhase::Installing) {
                return;
            }
            let (generation, _) = Self::new_task(&mut st);
            if !silent {
                self.set_phase(&mut st, UpdaterPhase::Checking);
            }
            generation
        };
        let svc = self.clone();
        std::thread::spawn(move || svc.run_check(generation, silent));
    }

    fn run_check(&self, generation: u64, silent: bool) {
        let host = &self.inner.host;
        let keys = &self.inner.config.keys;
        {
            // Under the lock with a live generation no download of ours is in flight (starting one
            // bumps the generation): every `<temp_prefix>-<UUID>.zip` is debris (PLAN §11).
            let st = self.lock();
            if st.generation != generation {
                return;
            }
            self.inner.engine.remove_stale_downloads();
        }
        let result = self.inner.engine.check_for_update(&host.current_version(), UpdateChannel::Stable);
        let mut st = self.lock();
        if st.generation != generation {
            return; // cancelled
        }
        match result {
            Ok(release) => {
                host.set_date(&keys.last_check, SystemTime::now());
                let Some(release) = release else {
                    self.set_phase(&mut st, UpdaterPhase::UpToDate(SystemTime::now()));
                    return;
                };
                let pending_path = host.string(&keys.pending_path);
                if host.string(&keys.pending_version).as_deref() == Some(release.version.as_str())
                    && let Some(path) = pending_path.filter(|p| std::path::Path::new(p).exists())
                {
                    st.staged_app = Some(PathBuf::from(path));
                    st.pending_release = Some(release.clone());
                    self.set_phase(&mut st, UpdaterPhase::ReadyToInstall(release));
                } else if silent && st.auto_update {
                    drop(st);
                    self.download_and_install(release);
                } else {
                    let version = release.version.clone();
                    self.set_phase(&mut st, UpdaterPhase::Available(release));
                    drop(st);
                    if silent {
                        self.notify_available(&version);
                    }
                }
            }
            Err(UpdateError::Cancelled) => {}
            Err(e) => {
                if !silent {
                    let msg = self.message(&e);
                    self.set_phase(&mut st, UpdaterPhase::Failed(msg));
                }
            }
        }
    }

    fn download_and_install(&self, release: UpdateRelease) {
        let (generation, token) = {
            let mut st = self.lock();
            let t = Self::new_task(&mut st);
            st.pending_release = Some(release.clone());
            st.progress = None;
            self.set_phase(&mut st, UpdaterPhase::Downloading(0.0));
            t
        };
        let svc = self.clone();
        std::thread::spawn(move || svc.run_download(generation, token, release));
    }

    fn run_download(&self, generation: u64, token: CancelToken, release: UpdateRelease) {
        let progress = |p: crate::logic::UpdateProgress| {
            let mut st = self.lock();
            if st.generation == generation {
                st.progress = Some(p);
                self.set_phase(&mut st, UpdaterPhase::Downloading(p.fraction()));
            }
        };
        // The zip never outlives this run: staged (or failed to stage, or cancelled) → deleted (PLAN §11).
        let result = self.inner.engine.download_and_verify(&release, &progress, &token).and_then(|zip| {
            let staged = {
                let mut st = self.lock();
                if st.generation == generation {
                    self.set_phase(&mut st, UpdaterPhase::Installing);
                    drop(st);
                    self.inner.engine.stage(&zip)
                } else {
                    Err(UpdateError::Cancelled)
                }
            };
            let _ = std::fs::remove_file(&zip);
            staged
        });
        let mut st = self.lock();
        if st.generation != generation {
            return;
        }
        match result {
            Ok(staged) => {
                let keys = &self.inner.config.keys;
                st.staged_app = Some(staged.clone());
                self.inner.host.set_string(&keys.pending_version, &release.version);
                self.inner.host.set_string(&keys.pending_path, &staged.to_string_lossy());
                self.set_phase(&mut st, UpdaterPhase::ReadyToInstall(release));
            }
            Err(UpdateError::Cancelled) => {}
            Err(e) => {
                let msg = self.message(&e);
                self.set_phase(&mut st, UpdaterPhase::Failed(msg));
            }
        }
    }

    /// `prepareForRestart` (`:178-189`).
    fn prepare_for_restart(&self) -> bool {
        let host = &self.inner.host;
        let config = &self.inner.config;
        let mut st = self.lock();
        let path = st
            .staged_app
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|| host.string(&config.keys.pending_path));
        let Some(path) = path else { return false };
        let Some(dest) = engine::install_destination_for(&host.resolved_bundle_path(), &config.bundle_id) else {
            let msg = host.localized("update.err.translocated");
            self.set_phase(&mut st, UpdaterPhase::Failed(msg));
            return false;
        };
        host.remove(&config.keys.pending_version);
        host.remove(&config.keys.pending_path);
        host.apply_on_quit(&path, &dest, true);
        true
    }

    /// From `applicationWillTerminate`: apply a staged update on quit without relaunch
    /// (`:194-201`). Static in Swift; callable without a service instance (same `config` as the
    /// service's).
    pub fn apply_pending_on_quit(host: &dyn UpdaterHost, config: &UpdaterConfig) {
        let keys = &config.keys;
        let Some(path) = host.string(&keys.pending_path) else { return };
        if !std::path::Path::new(&path).exists() {
            return;
        }
        let Some(dest) = engine::install_destination_for(&host.resolved_bundle_path(), &config.bundle_id) else { return };
        host.apply_on_quit(&path, &dest, false);
        host.remove(&keys.pending_path);
        host.remove(&keys.pending_version);
    }

    /// One notification per version (`:230-239`); skipped when `config.notify_available` is off.
    fn notify_available(&self, version: &str) {
        let host = &self.inner.host;
        let config = &self.inner.config;
        if !config.notify_available || host.string(&config.keys.notified).as_deref() == Some(version) {
            return;
        }
        host.set_string(&config.keys.notified, version);
        host.notify(&config.app_name, &host.localized("update.notify").replace("{v}", version));
    }

    /// Error → localized message (`:241-250`).
    fn message(&self, e: &UpdateError) -> String {
        self.inner.host.localized(error_key(e))
    }
}

/// Localization key for an error (`UpdaterService.swift:241-250`).
pub fn error_key(e: &UpdateError) -> &'static str {
    match e {
        UpdateError::ChecksumMismatch => "update.err.checksum",
        UpdateError::MissingChecksum => "update.err.missingChecksum",
        UpdateError::NoAppInArchive => "update.err.noApp",
        UpdateError::InstallFailed(_) => "update.err.install",
        _ => "update.err.network",
    }
}

fn timer_loop(weak: Weak<Inner>) {
    loop {
        let Some(interval) = weak.upgrade().map(|i| i.timings.poll_interval) else { return };
        // Sleep in slices so a dropped service ends the thread promptly.
        let mut left = interval;
        while !left.is_zero() {
            let step = left.min(Duration::from_secs(1));
            std::thread::sleep(step);
            left -= step;
            if weak.strong_count() == 0 {
                return;
            }
        }
        match weak.upgrade() {
            Some(inner) => UpdaterService { inner }.check_in_background(),
            None => return,
        }
    }
}

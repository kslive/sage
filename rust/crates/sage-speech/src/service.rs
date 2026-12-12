//! `SpeechService` (`ARCHITECTURE.md` §6.14): the single owner of speech state — selection,
//! downloads, mic availability (observable, recomputed on every download/delete/selection change:
//! fix of 1.1.0 bug 1, no relaunch), Settings/Onboarding rows, and dictation sessions (one at a time).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use kit_asr::{AsrConfig, AsrError, ModelDownloadState, TranscriptionEvent, TranscriptionService};
use kit_platform::prefs::Defaults;
use sage_core::keys;
use sage_core::localization::{self, AppLanguage, Key};
use sage_core::settings::{self, SettingsOn};

use crate::backend::{AudioSourceFactory, FixedMicPermission, MicPermission, MicSource, Recognizer, SystemMicPermission};
use crate::catalog::{self, CATALOG, Selection, SpeechLanguage, SpeechModelSpec};
use crate::session::{self, DictationHandle, SessionParams, SessionTiming, VoiceEvent, VoiceSink};
use sage_core::chat_model::VoicePhase;

/// Download/install state of a speech model row.
#[derive(Clone, Debug, PartialEq)]
pub enum RowState {
    Absent,
    /// Honest bytes: finished files + in-flight bytes, never steps back (kit-asr).
    Downloading { done: u64, total: u64 },
    Ready,
    Failed(AsrError),
}

impl RowState {
    fn from_kit(s: Option<&ModelDownloadState>) -> RowState {
        match s {
            None | Some(ModelDownloadState::Absent) => RowState::Absent,
            Some(ModelDownloadState::Downloading(p)) => RowState::Downloading { done: p.done_bytes, total: p.total_bytes },
            Some(ModelDownloadState::Ready) => RowState::Ready,
            Some(ModelDownloadState::Failed(e)) => RowState::Failed(e.clone()),
        }
    }

    /// «12,3 МБ / 37 МБ» while downloading in the app UI language (`sage_core::formatting::progress`,
    /// shared with the LLM rows).
    pub fn progress_label(&self, lang: AppLanguage) -> Option<String> {
        match self {
            RowState::Downloading { done, total } => {
                Some(sage_core::formatting::progress(*done as i64, (*total).max(*done) as i64, lang))
            }
            _ => None,
        }
    }
}

/// Localized text of a failed download/load.
pub fn failure_text(e: &AsrError, lang: AppLanguage) -> String {
    match e {
        AsrError::NeedsAppleSilicon => localization::tr(lang, Key::SpeechNeedsAppleSilicon).to_owned(),
        AsrError::Download(m) if !m.is_empty() && m != "cancelled" => {
            format!("{} · {m}", localization::tr(lang, Key::SpeechDownloadFailed))
        }
        _ => localization::tr(lang, Key::SpeechDownloadFailed).to_owned(),
    }
}

/// One model row (Settings › Speech recognition, onboarding voice step). Views localize
/// `spec.description` and map it onto the shared model-row component.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechRow {
    pub spec: &'static SpeechModelSpec,
    /// «Recommended» badge: the default model of this Mac.
    pub recommended: bool,
    /// Runs on this Mac (false = dimmed «Apple Silicon only», no actions).
    pub available: bool,
    /// The persisted choice.
    pub selected: bool,
    pub state: RowState,
}

/// Everything the Speech section needs in one snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechRows {
    pub models: Vec<SpeechRow>,
    /// «No voice input» chosen.
    pub off_selected: bool,
    /// TinyASR recognition language (picker under the TinyASR card).
    pub language: SpeechLanguage,
    /// The mic button is shown.
    pub voice_available: bool,
}

/// Session seams (production = microphone + TCC + kit recognizer).
pub struct SpeechBackends {
    /// `None` = the kit `TranscriptionService` itself.
    pub recognizer: Option<Arc<dyn Recognizer>>,
    pub audio: AudioSourceFactory,
    pub permission: Arc<dyn MicPermission>,
    pub timing: SessionTiming,
}

impl SpeechBackends {
    pub fn system() -> SpeechBackends {
        SpeechBackends {
            recognizer: None,
            audio: MicSource::factory(),
            permission: Arc::new(SystemMicPermission),
            timing: SessionTiming::default(),
        }
    }

    /// Recorded audio, permission already granted (tests, live QA): no microphone, no prompt.
    pub fn fixture(audio: AudioSourceFactory) -> SpeechBackends {
        SpeechBackends {
            recognizer: None,
            audio,
            permission: Arc::new(FixedMicPermission { authorized: true, grant: true }),
            timing: SessionTiming::default(),
        }
    }
}

/// Defaults domain the speech keys live in.
#[derive(Clone)]
pub enum SpeechPrefs {
    /// The app's domain (`prefs::standard()`: bundle id or `SAGE_DEFAULTS_SUITE`).
    App,
    /// A specific suite (tests).
    Suite(Arc<Defaults>),
}

impl SpeechPrefs {
    pub fn defaults(&self) -> &Defaults {
        match self {
            SpeechPrefs::App => kit_platform::prefs::standard(),
            SpeechPrefs::Suite(d) => d,
        }
    }
}

type Observer = Arc<dyn Fn() + Send + Sync>;

struct Inner {
    asr: TranscriptionService,
    prefs: SpeechPrefs,
    recognizer: Arc<dyn Recognizer>,
    audio: AudioSourceFactory,
    permission: Arc<dyn MicPermission>,
    timing: SessionTiming,
    observers: Mutex<Vec<(u64, Observer)>>,
    next_observer: AtomicU64,
    active: Mutex<Option<DictationHandle>>,
    subscriptions: Mutex<Vec<settings::Subscription>>,
}

impl Inner {
    fn notify(&self) {
        let observers: Vec<Observer> =
            self.observers.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, f)| f.clone()).collect();
        for f in observers {
            f();
        }
    }
}

/// Live observation; dropping it unsubscribes.
#[must_use = "dropping the observer unsubscribes immediately"]
pub struct SpeechObserver {
    inner: Weak<Inner>,
    id: u64,
}

impl Drop for SpeechObserver {
    fn drop(&mut self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.observers.lock().unwrap_or_else(|e| e.into_inner()).retain(|(id, _)| *id != self.id);
        }
    }
}

/// Speech for the whole app (one instance, cloned into every chat panel and Settings).
#[derive(Clone)]
pub struct SpeechService {
    inner: Arc<Inner>,
}

impl SpeechService {
    /// Production service over the app's defaults domain.
    pub fn new(config: AsrConfig) -> SpeechService {
        SpeechService::with_backends(config, SpeechPrefs::App, SpeechBackends::system())
    }

    pub fn with_backends(config: AsrConfig, prefs: SpeechPrefs, backends: SpeechBackends) -> SpeechService {
        let selected = Selection::read(&SettingsOn::new(prefs.defaults())).model();
        let asr = TranscriptionService::new(config, selected);
        let recognizer = backends.recognizer.unwrap_or_else(|| Arc::new(asr.clone()) as Arc<dyn Recognizer>);
        let inner = Arc::new(Inner {
            asr,
            prefs,
            recognizer,
            audio: backends.audio,
            permission: backends.permission,
            timing: backends.timing,
            observers: Mutex::new(Vec::new()),
            next_observer: AtomicU64::new(1),
            active: Mutex::new(None),
            subscriptions: Mutex::new(Vec::new()),
        });
        let weak = Arc::downgrade(&inner);
        inner.asr.set_listener(Arc::new({
            let weak = weak.clone();
            move |_e: TranscriptionEvent| {
                if let Some(inner) = weak.upgrade() {
                    inner.notify();
                }
            }
        }));
        let subs = [keys::SPEECH_MODEL, keys::SPEECH_LANGUAGE]
            .into_iter()
            .map(|key| {
                let weak = weak.clone();
                settings::subscribe(
                    key,
                    Arc::new(move || {
                        if let Some(inner) = weak.upgrade() {
                            inner.notify();
                        }
                    }),
                )
            })
            .collect();
        *inner.subscriptions.lock().unwrap_or_else(|e| e.into_inner()) = subs;
        SpeechService { inner }
    }

    /// The kit service (quit drain, QA).
    pub fn transcription(&self) -> &TranscriptionService {
        &self.inner.asr
    }

    fn settings(&self) -> SettingsOn<'_> {
        SettingsOn::new(self.inner.prefs.defaults())
    }

    /// Calls `f` after any change of download states, loader status, selection or language. Runs
    /// on the changing thread (possibly under the kit lock): hop to main, then read the getters —
    /// never call the service synchronously from `f`.
    pub fn observe(&self, f: Arc<dyn Fn() + Send + Sync>) -> SpeechObserver {
        let id = self.inner.next_observer.fetch_add(1, Ordering::Relaxed);
        self.inner.observers.lock().unwrap_or_else(|e| e.into_inner()).push((id, f));
        SpeechObserver { inner: Arc::downgrade(&self.inner), id }
    }

    // ── selection ───────────────────────────────────────────────────────────────────────────────

    pub fn selection(&self) -> Selection {
        Selection::read(&self.settings())
    }

    /// Persists the choice (`off` included — fix of bug 2). Notifies observers.
    pub fn select(&self, s: Selection) {
        self.settings().set_speech_model(s.raw());
    }

    pub fn language(&self) -> SpeechLanguage {
        SpeechLanguage::read(&self.settings())
    }

    pub fn set_language(&self, l: SpeechLanguage) {
        self.settings().set_speech_language(l.raw());
    }

    // ── availability, catalog, rows ─────────────────────────────────────────────────────────────

    /// The mic button is shown: selection ≠ Off, the model runs on this Mac and is downloaded
    /// (spec 04 §7.3). Reads the cached kit states — no disk access, safe on main.
    pub fn available(&self) -> bool {
        self.selection().model().is_some_and(|id| {
            catalog::is_available(id) && matches!(self.inner.asr.states().get(id), Some(ModelDownloadState::Ready))
        })
    }

    /// Microphone already authorized (overlay skips the «Requesting access» title).
    pub fn mic_authorized(&self) -> bool {
        self.inner.permission.authorized()
    }

    pub fn catalog(&self) -> &'static [SpeechModelSpec] {
        &CATALOG
    }

    pub fn states(&self) -> HashMap<String, ModelDownloadState> {
        self.inner.asr.states()
    }

    pub fn rows(&self) -> SpeechRows {
        let states = self.inner.asr.states();
        let selection = self.selection();
        let default = catalog::default_id();
        SpeechRows {
            models: CATALOG
                .iter()
                .map(|spec| SpeechRow {
                    spec,
                    recommended: spec.id == default,
                    available: catalog::is_available(spec.id),
                    selected: selection == Selection::Model(spec.id),
                    state: RowState::from_kit(states.get(spec.id)),
                })
                .collect(),
            off_selected: selection == Selection::Off,
            language: self.language(),
            voice_available: self.available(),
        }
    }

    // ── downloads ───────────────────────────────────────────────────────────────────────────────

    /// Starts (or joins) a download; TinyASR on Intel → `Failed(NeedsAppleSilicon)`.
    pub fn download(&self, id: &str) {
        self.inner.asr.start_download(id);
    }

    /// Cancels a running download (a partial GigaAM folder is removed).
    pub fn cancel(&self, id: &str) {
        self.inner.asr.cancel_download(id);
    }

    /// Deletes a model. Deleting the selected one falls back to the other downloaded model that runs
    /// here; with none, the selection is kept (mic hidden; «Download» restores it — LLM parity).
    pub fn delete(&self, id: &str) {
        self.inner.asr.delete(id);
        if self.selection().model() == Some(id)
            && let Some(other) = CATALOG
                .iter()
                .find(|m| m.id != id && catalog::is_available(m.id) && self.inner.asr.is_downloaded(m.id))
        {
            self.select(Selection::Model(other.id));
        }
        self.inner.notify();
    }

    // ── dictation ───────────────────────────────────────────────────────────────────────────────

    /// Starts a dictation with the selected model. The language is resolved now (UI language of
    /// this moment for `Interface`). A running session (another chat) is cancelled first. When
    /// voice input is unavailable the handle is inert and `on` receives `Phase(Off)`.
    pub fn start(&self, lang: SpeechLanguage, on: Arc<dyn Fn(VoiceEvent) + Send + Sync>) -> DictationHandle {
        let mut active = self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = active.take() {
            prev.cancel();
        }
        let model = self.selection().model().filter(|_| self.available());
        let ui = localization::language();
        let on: VoiceSink = on;
        let Some(model) = model else {
            on(VoiceEvent::Phase(VoicePhase::Off));
            return DictationHandle::inert();
        };
        let engine = catalog::spec(model).map(|s| s.engine).unwrap_or(kit_asr::TranscriptionEngine::GigaAM);
        let handle = session::spawn(SessionParams {
            model,
            engine,
            language: lang.code(ui),
            start_language: ui.raw(),
            recognizer: self.inner.recognizer.clone(),
            permission: self.inner.permission.clone(),
            audio: self.inner.audio.clone(),
            timing: self.inner.timing,
            on,
        });
        *active = Some(handle.clone());
        handle
    }

    /// Cancels the running dictation, if any (vault switch, quit).
    pub fn cancel_dictation(&self) {
        if let Some(h) = self.inner.active.lock().unwrap_or_else(|e| e.into_inner()).take() {
            h.cancel();
        }
    }

    /// Quit drain: a session thread or native decode still running.
    pub fn has_in_flight_work(&self) -> bool {
        let active = self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
        active.as_ref().is_some_and(|h| !h.is_finished()) || TranscriptionService::has_in_flight_work()
    }
}

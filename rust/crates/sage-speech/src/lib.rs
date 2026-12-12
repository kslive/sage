//! Chat dictation (specs/04 §7; ARCHITECTURE.md §6.14): model selection, downloads with honest
//! progress, observable mic availability, the dictation session (live TinyASR stream / GigaAM
//! growing window, final pass on ✓), the composer-side state machine, Settings/Onboarding rows and
//! the Whisper → TinyASR/GigaAM migration (M3). UI lives in `sage_app::ui::voice`.

pub mod backend;
pub mod catalog;
pub mod config;
pub mod migration;
pub mod model;
pub mod service;
pub mod session;
pub mod testing;

pub use backend::{
    AudioSource, AudioSourceFactory, Decode, FixedMicPermission, FixtureSource, LiveStream, MIC_PRIVACY_URL, MicPermission,
    MicSource, Recognizer, SampleSink, SystemMicPermission, VoiceError,
};
pub use catalog::{CATALOG, Selection, SpeechLanguage, SpeechModelSpec};
pub use kit_asr::{AsrError, ModelDownloadState};
pub use config::{SAGE_TINYASR_HELPER, asr_config};
pub use model::{Deliver, DictationModel, VoiceAction};
pub use sage_core::chat_model::VoicePhase;
pub use service::{RowState, SpeechBackends, SpeechObserver, SpeechPrefs, SpeechRow, SpeechRows, SpeechService, failure_text};
pub use session::{DictationHandle, LEVEL_BARS, LiveFold, SessionTiming, VoiceEvent, VoiceSink};

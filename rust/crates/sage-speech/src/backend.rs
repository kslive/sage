//! Seams of a dictation session (specs/04 §7.4, §12): microphone permission, the 16 kHz audio
//! source and the recognizer. Production uses kit-audio (`MicCapture` + `Converter`, TCC) and
//! kit-asr (`TranscriptionService`); tests inject a fixture WAV source, a scripted permission and,
//! for the state-machine tests, a fake recognizer — never the microphone or a permission prompt.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use kit_asr::{
    AsrError, Pass, TinyASRLiveStream, TinyASRLiveUpdate, TranscriptSegment, TranscriptionService, TranscriptionStatus,
};
use kit_audio::av::{Converter, Format, PcmBuffer};
use kit_audio::MicCapture;
use sage_core::localization::Key;

/// System Settings › Privacy & Security › Microphone (toast action of [`VoiceError::PermissionDenied`]).
pub const MIC_PRIVACY_URL: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";

/// Why a dictation ended without text. Every variant is shown as a toast (1.1.0 was silent, bug 8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceError {
    /// Microphone access denied/restricted.
    PermissionDenied,
    /// The microphone could not be started (no input device, HAL error).
    Microphone(String),
    /// TinyASR selected on an Intel Mac.
    NeedsAppleSilicon,
    /// The model could not be loaded (missing files, sherpa-onnx failure).
    ModelLoad(String),
    /// The recognizer failed while decoding (TinyASR helper crash/timeout).
    Recognition(String),
}

impl VoiceError {
    /// Toast text.
    pub fn toast(&self) -> Key {
        match self {
            VoiceError::PermissionDenied => Key::ToastMicDenied,
            VoiceError::Microphone(_) => Key::ToastMicFailed,
            VoiceError::NeedsAppleSilicon => Key::SpeechNeedsAppleSilicon,
            VoiceError::ModelLoad(_) => Key::ToastVoiceModelFailed,
            VoiceError::Recognition(_) => Key::ToastVoiceFailed,
        }
    }

    /// Toast action «Open System Settings» → [`MIC_PRIVACY_URL`].
    pub fn action(&self) -> Option<(Key, &'static str)> {
        (*self == VoiceError::PermissionDenied).then_some((Key::ToastMicOpenSettings, MIC_PRIVACY_URL))
    }

    /// Diagnostic for the log (never contains transcript text).
    pub fn detail(&self) -> &str {
        match self {
            VoiceError::PermissionDenied => "permission denied",
            VoiceError::NeedsAppleSilicon => "needs Apple Silicon",
            VoiceError::Microphone(m) | VoiceError::ModelLoad(m) | VoiceError::Recognition(m) => m,
        }
    }
}

// ── permission ───────────────────────────────────────────────────────────────────────────────────

/// Microphone TCC access. `request` may block on the system prompt (called on the session thread).
pub trait MicPermission: Send + Sync {
    fn authorized(&self) -> bool;
    fn request(&self) -> bool;
}

/// `AVCaptureDevice` authorization (kit-audio).
pub struct SystemMicPermission;

impl MicPermission for SystemMicPermission {
    fn authorized(&self) -> bool {
        kit_audio::permission::mic_authorized()
    }
    fn request(&self) -> bool {
        kit_audio::permission::request_mic_permission()
    }
}

/// Scripted permission (tests, live QA): never prompts.
pub struct FixedMicPermission {
    pub authorized: bool,
    /// Answer of the (simulated) prompt when not authorized.
    pub grant: bool,
}

impl MicPermission for FixedMicPermission {
    fn authorized(&self) -> bool {
        self.authorized
    }
    fn request(&self) -> bool {
        self.authorized || self.grant
    }
}

// ── audio source ────────────────────────────────────────────────────────────────────────────────

/// Receives 16 kHz mono f32 samples (realtime thread for the microphone: keep it short).
pub type SampleSink = Arc<dyn Fn(&[f32]) + Send + Sync>;

/// A capture source delivering 16 kHz mono samples.
pub trait AudioSource: Send {
    fn start(&mut self, sink: SampleSink) -> Result<(), VoiceError>;
    /// Stops delivery; no sink call happens after it returns.
    fn stop(&mut self);
}

/// Factory of a fresh source per session.
pub type AudioSourceFactory = Arc<dyn Fn() -> Box<dyn AudioSource> + Send + Sync>;

/// Device-rate converter state, created on the first buffer (the device format is known then).
struct MicChain {
    input: Format,
    converter: Converter,
    out: PcmBuffer,
}

/// The default input device through AUHAL (`MicCapture`) → `AVAudioConverter` → 16 kHz mono
/// (spec 04 §7.4.2; 1.1.0 used AVAudioEngine + AVAudioConverter, same converter).
pub struct MicSource {
    mic: MicCapture,
    stopped: Arc<AtomicBool>,
}

impl MicSource {
    pub fn new() -> MicSource {
        MicSource { mic: MicCapture::new(), stopped: Arc::new(AtomicBool::new(false)) }
    }

    pub fn factory() -> AudioSourceFactory {
        Arc::new(|| Box::new(MicSource::new()) as Box<dyn AudioSource>)
    }
}

impl Default for MicSource {
    fn default() -> Self {
        Self::new()
    }
}

fn convert(chain: &mut Option<MicChain>, buf: &PcmBuffer) -> Option<()> {
    let format = buf.format();
    let stale = chain.as_ref().is_none_or(|c| {
        c.input.sample_rate() != format.sample_rate() || c.input.channel_count() != format.channel_count()
    });
    let target = Format::float32(16_000.0, 1)?;
    if stale {
        let converter = Converter::new(&format, &target)?;
        let out = PcmBuffer::new(&target, 4096)?;
        *chain = Some(MicChain { input: format.clone(), converter, out });
    }
    let c = chain.as_mut()?;
    let need = (f64::from(buf.frame_length()) * 16_000.0 / format.sample_rate()).ceil() as u32 + 16;
    if need > c.out.frame_capacity() {
        c.out = PcmBuffer::new(&target, need)?;
    }
    c.converter.convert_streaming(&c.out, buf).then_some(())
}

impl AudioSource for MicSource {
    fn start(&mut self, sink: SampleSink) -> Result<(), VoiceError> {
        let chain: Mutex<Option<MicChain>> = Mutex::new(None);
        let stopped = self.stopped.clone();
        stopped.store(false, Ordering::SeqCst);
        self.mic.on_buffer = Some(Arc::new(move |buf: &PcmBuffer, _host: u64| {
            if stopped.load(Ordering::Relaxed) {
                return;
            }
            let Ok(mut chain) = chain.try_lock() else { return };
            if convert(&mut chain, buf).is_some()
                && let Some(c) = chain.as_ref()
                && let Some(samples) = c.out.channel(0)
                && !samples.is_empty()
            {
                sink(samples);
            }
        }));
        self.mic.start(None).map_err(|e| VoiceError::Microphone(e.to_string()))
    }

    fn stop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.mic.stop();
    }
}

/// Recorded 16 kHz samples fed like a microphone (tests, live QA, benches): `block` samples per
/// call, every `pace` (real time = 1600 samples / 100 ms; `None` = as fast as possible).
pub struct FixtureSource {
    samples: Arc<Vec<f32>>,
    block: usize,
    pace: Option<Duration>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FixtureSource {
    pub fn new(samples: Arc<Vec<f32>>, block: usize, pace: Option<Duration>) -> FixtureSource {
        FixtureSource { samples, block: block.max(1), pace, stop: Arc::new(AtomicBool::new(false)), thread: None }
    }

    /// Any AVAudioFile (resampled to 16 kHz mono with the Swift-identical converter path).
    pub fn from_file(path: &Path, block: usize, pace: Option<Duration>) -> FixtureSource {
        FixtureSource::new(Arc::new(kit_asr::load_samples_16k(path)), block, pace)
    }

    /// Factory replaying the same samples in real time (100 ms blocks) every session.
    pub fn factory(samples: Arc<Vec<f32>>, pace: Option<Duration>) -> AudioSourceFactory {
        Arc::new(move || Box::new(FixtureSource::new(samples.clone(), 1600, pace)) as Box<dyn AudioSource>)
    }
}

impl AudioSource for FixtureSource {
    fn start(&mut self, sink: SampleSink) -> Result<(), VoiceError> {
        let (samples, block, pace, stop) = (self.samples.clone(), self.block, self.pace, self.stop.clone());
        stop.store(false, Ordering::SeqCst);
        self.thread = Some(
            std::thread::Builder::new()
                .name("sage-speech-fixture".into())
                .spawn(move || {
                    for chunk in samples.chunks(block) {
                        if stop.load(Ordering::SeqCst) {
                            return;
                        }
                        sink(chunk);
                        if let Some(p) = pace {
                            std::thread::sleep(p);
                        }
                    }
                })
                .map_err(|e| VoiceError::Microphone(e.to_string()))?,
        );
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for FixtureSource {
    fn drop(&mut self) {
        self.stop();
    }
}

// ── recognizer ──────────────────────────────────────────────────────────────────────────────────

/// A live (streaming) recognizer process: TinyASR stream mode.
pub trait LiveStream: Send + Sync {
    /// ≤ 5120 samples; blocks until the recognizer answers.
    fn push(&self, samples: &[f32]) -> Result<Vec<TinyASRLiveUpdate>, String>;
    /// Terminates the process; a blocked `push` returns an error.
    fn stop(&self);
}

impl LiveStream for TinyASRLiveStream {
    fn push(&self, samples: &[f32]) -> Result<Vec<TinyASRLiveUpdate>, String> {
        TinyASRLiveStream::push(self, samples).map_err(|e| e.to_string())
    }
    fn stop(&self) {
        TinyASRLiveStream::stop(self)
    }
}

/// Kind of a whole-buffer decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decode {
    /// Growing-window live decode (GigaAM); abortable.
    Live,
    /// The final pass after ✓ (TinyASR beam 4); abortable only by a cancel.
    Final,
}

/// Model load + decoding. Blocking; never called on the main thread.
pub trait Recognizer: Send + Sync {
    /// Called once when a session starts (clears a stale abort request of an earlier session).
    fn begin_session(&self);
    /// Loads `model` (already downloaded). Blocks until ready or failed.
    fn ensure_loaded(&self, model: &str) -> Result<(), VoiceError>;
    /// Opens a streaming session when the loaded engine streams (TinyASR); `Ok(None)` otherwise.
    fn open_live(&self, language: Option<&str>, start_language: &str) -> Result<Option<Arc<dyn LiveStream>>, VoiceError>;
    /// Decodes a whole 16 kHz buffer into trimmed text.
    fn decode(&self, samples: &[f32], language: Option<&str>, kind: Decode) -> Result<String, VoiceError>;
    /// Stops an in-flight [`Recognizer::decode`] as soon as possible (result discarded).
    fn abort(&self);
    /// Frees the model (1.1.0 parity: nothing stays resident between dictations).
    fn unload(&self);
}

/// Segment texts joined with one space, cleaned and trimmed (spec 04 §7.4.3).
pub fn join_segments(segments: &[TranscriptSegment]) -> String {
    let parts: Vec<String> = segments
        .iter()
        .map(|s| TranscriptionService::clean_text(&s.text))
        .filter(|t| !t.is_empty())
        .collect();
    parts.join(" ").trim().to_owned()
}

fn load_error(e: &AsrError) -> VoiceError {
    match e {
        AsrError::NeedsAppleSilicon => VoiceError::NeedsAppleSilicon,
        other => VoiceError::ModelLoad(other.to_string()),
    }
}

impl Recognizer for TranscriptionService {
    fn begin_session(&self) {
        self.clear_abort();
    }

    fn ensure_loaded(&self, model: &str) -> Result<(), VoiceError> {
        TranscriptionService::ensure_loaded(self, model);
        match self.status() {
            TranscriptionStatus::Ready if self.loaded_model().as_deref() == Some(model) => Ok(()),
            TranscriptionStatus::Error(e) => Err(load_error(&e)),
            other => Err(VoiceError::ModelLoad(format!("{model} not loaded ({other:?})"))),
        }
    }

    fn open_live(&self, language: Option<&str>, start_language: &str) -> Result<Option<Arc<dyn LiveStream>>, VoiceError> {
        match self.make_tinyasr_live_stream(language, start_language) {
            Ok(Some(s)) => Ok(Some(Arc::new(s))),
            Ok(None) => Ok(None),
            Err(e) => Err(VoiceError::Recognition(e.to_string())),
        }
    }

    fn decode(&self, samples: &[f32], language: Option<&str>, kind: Decode) -> Result<String, VoiceError> {
        if kind == Decode::Final {
            self.clear_abort();
        }
        let segments = self.transcribe_samples(samples, language, Pass::FinalInterruptible);
        if let TranscriptionStatus::Error(e) = self.status() {
            return Err(VoiceError::Recognition(e.to_string()));
        }
        Ok(join_segments(&segments))
    }

    fn abort(&self) {
        self.request_abort();
    }

    fn unload(&self) {
        TranscriptionService::unload(self);
    }
}

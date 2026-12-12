//! Test doubles for apps and other crates' interaction tests (no microphone, no prompt, no model):
//! a scripted [`Recognizer`], locally "installed" model folders and synthetic audio. Production
//! code never uses this module.

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kit_asr::{GigaAMFiles, TinyASRLiveUpdate, TinyAsrHelper, TranscriptSegment, TranscriptionCatalog};

use crate::backend::{Decode, LiveStream, Recognizer, VoiceError};
use crate::session::SessionTiming;

/// Makes GigaAM count as downloaded under `root` (its four files exist).
pub fn install_giga(root: &Path) -> std::io::Result<()> {
    let dir = root.join("models/gigaam").join(TranscriptionCatalog::GIGAAM_ID);
    fs::create_dir_all(&dir)?;
    for n in GigaAMFiles::NAMES {
        fs::write(dir.join(n), b"x")?;
    }
    Ok(())
}

/// Makes TinyASR count as installed under `root` for `helper` (exact-size sparse files, executable helper).
pub fn install_tiny(root: &Path, helper: &TinyAsrHelper) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = root.join("models/tinyasr").join(TranscriptionCatalog::TINY_ASR_ID);
    fs::create_dir_all(&dir)?;
    for a in kit_asr::tinyasr::assets(helper) {
        let path = dir.join(&a.name);
        fs::File::create(&path)?.set_len(a.installed_bytes.unwrap_or(1))?;
        if a.executable {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

/// `seconds` of a 220 Hz tone at `amp`, 16 kHz mono.
pub fn tone(seconds: f32, amp: f32) -> Arc<Vec<f32>> {
    let n = (seconds * 16_000.0) as usize;
    Arc::new((0..n).map(|i| amp * (i as f32 * 220.0 * std::f32::consts::TAU / 16_000.0).sin()).collect())
}

/// Fast live pacing for tests (10 ms tick, 30–60 ms GigaAM windows).
pub fn fast_timing() -> SessionTiming {
    SessionTiming {
        tick: Duration::from_millis(10),
        giga_min: Duration::from_millis(30),
        giga_max: Duration::from_millis(60),
        giga_live_limit: 30 * 16_000,
    }
}

/// One TinyASR stream update.
pub fn update(committed: &[&str], partial: Option<&str>) -> Vec<TinyASRLiveUpdate> {
    vec![TinyASRLiveUpdate {
        committed: committed.iter().map(|t| TranscriptSegment::new(*t, 0.0, 0.0)).collect(),
        partial: partial.map(|p| TranscriptSegment::new(p, 0.0, 0.0)),
    }]
}

/// Scripted recognizer state; every call is recorded in `calls`.
pub struct FakeRecognizer {
    /// `open_live` returns a stream (TinyASR) or `None` (GigaAM).
    pub streams: bool,
    pub load_delay: Duration,
    pub load_result: Result<(), VoiceError>,
    /// One batch of updates per live push (then empty batches).
    pub live: Mutex<Vec<Vec<TinyASRLiveUpdate>>>,
    /// Text of growing-window live decodes (GigaAM).
    pub live_decode: String,
    pub final_result: Mutex<Result<String, VoiceError>>,
    pub final_delay: Duration,
    pub calls: Mutex<Vec<String>>,
    /// Sample count of the last final pass.
    pub final_samples: Mutex<Option<usize>>,
}

impl FakeRecognizer {
    pub fn new(streams: bool) -> FakeRecognizer {
        FakeRecognizer {
            streams,
            load_delay: Duration::ZERO,
            load_result: Ok(()),
            live: Mutex::new(Vec::new()),
            live_decode: String::new(),
            final_result: Mutex::new(Ok(String::new())),
            final_delay: Duration::ZERO,
            calls: Mutex::new(Vec::new()),
            final_samples: Mutex::new(None),
        }
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn log(&self, s: String) {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).push(s);
    }
}

struct FakeStream(Arc<FakeRecognizer>);

impl LiveStream for FakeStream {
    fn push(&self, _samples: &[f32]) -> Result<Vec<TinyASRLiveUpdate>, String> {
        let mut live = self.0.live.lock().unwrap_or_else(|e| e.into_inner());
        Ok(if live.is_empty() { Vec::new() } else { live.remove(0) })
    }
    fn stop(&self) {
        self.0.log("stream-stop".into());
    }
}

/// [`Recognizer`] over a shared [`FakeRecognizer`] (pass it in `SpeechBackends::recognizer`).
pub struct FakeHandle(pub Arc<FakeRecognizer>);

impl Recognizer for FakeHandle {
    fn begin_session(&self) {
        self.0.log("begin".into());
    }
    fn ensure_loaded(&self, model: &str) -> Result<(), VoiceError> {
        self.0.log(format!("load {model}"));
        std::thread::sleep(self.0.load_delay);
        self.0.load_result.clone()
    }
    fn open_live(&self, language: Option<&str>, start: &str) -> Result<Option<Arc<dyn LiveStream>>, VoiceError> {
        self.0.log(format!("open_live {language:?} {start}"));
        Ok(self.0.streams.then(|| Arc::new(FakeStream(self.0.clone())) as Arc<dyn LiveStream>))
    }
    fn decode(&self, samples: &[f32], language: Option<&str>, kind: Decode) -> Result<String, VoiceError> {
        match kind {
            Decode::Live => {
                self.0.log("decode-live".into());
                Ok(self.0.live_decode.clone())
            }
            Decode::Final => {
                self.0.log(format!("decode-final {language:?}"));
                *self.0.final_samples.lock().unwrap_or_else(|e| e.into_inner()) = Some(samples.len());
                std::thread::sleep(self.0.final_delay);
                self.0.final_result.lock().unwrap_or_else(|e| e.into_inner()).clone()
            }
        }
    }
    fn abort(&self) {
        self.0.log("abort".into());
    }
    fn unload(&self) {
        self.0.log("unload".into());
    }
}

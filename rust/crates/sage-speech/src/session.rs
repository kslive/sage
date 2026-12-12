//! One dictation session (specs/04 §7.4): permission → capture (16 kHz) → live text (TinyASR stream /
//! GigaAM growing window) → ✓ final pass or × cancel → unload. Runs on its own thread; events go to the
//! caller's sink (any thread — the app hops to main). Deliberate fixes vs 1.1.0 (spec 04 §2.7/§11):
//! live text is produced for display (bug 3), ✓ before the model is loaded waits for it instead of
//! dropping the audio (bug 4), cancel never runs a final pass (bug 7), failures are reported as
//! [`VoiceEvent::Error`] (bug 8), the recognition language is read when the session starts (bug 10).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use kit_asr::{TinyASRLiveUpdate, TranscriptionEngine};
use kit_audio::AudioLevel;
use sage_core::chat_model::VoicePhase;

use crate::backend::{AudioSourceFactory, Decode, LiveStream, MicPermission, Recognizer, SampleSink, VoiceError};

/// Number of level bars in the orb (1.1.0 `waveLevels`).
pub const LEVEL_BARS: usize = 7;
/// Initial bar height (1.1.0 `0.12`).
pub const LEVEL_REST: f32 = 0.12;
/// Samples per level reading: 2048 device frames at 48 kHz (1.1.0 tap size) ≈ 42.7 ms → ≈ 23 Hz,
/// under the 30 Hz main-thread budget.
pub const LEVEL_WINDOW: usize = 683;
/// Captures of ≤ 0.1 s are treated as empty (1.1.0 `captured.count <= 1600`).
pub const MIN_SAMPLES: usize = 1600;
/// TinyASR live block: 0.2 s (Ember cadence).
pub const LIVE_BLOCK: usize = 3200;
/// GigaAM live decodes skip windows whose new audio peaks below this (Ember `SILENCE_PEAK`).
pub const SILENCE_PEAK: f32 = 0.02;

/// Event of a running session.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceEvent {
    Phase(VoicePhase),
    /// The 7-bar shift register after a new reading (oldest first).
    Level([f32; LEVEL_BARS]),
    /// Text recognized so far (display only).
    LiveText(String),
    /// Result after ✓ (may be empty: nothing recognized). Followed by `Phase(Off)`.
    Final(String),
    /// The session failed. Followed by `Phase(Off)`.
    Error(VoiceError),
}

pub type VoiceSink = Arc<dyn Fn(VoiceEvent) + Send + Sync>;

/// Live pacing (tests shorten it).
#[derive(Clone, Copy, Debug)]
pub struct SessionTiming {
    /// Live loop tick (TinyASR feed cadence): 100 ms.
    pub tick: Duration,
    /// GigaAM growing-window decode interval bounds: 1.8–4.0 s, adaptive (never stacks decodes).
    pub giga_min: Duration,
    pub giga_max: Duration,
    /// GigaAM live decoding stops after this much audio (cost grows with length); the final pass
    /// still covers everything.
    pub giga_live_limit: usize,
}

impl Default for SessionTiming {
    fn default() -> Self {
        SessionTiming {
            tick: Duration::from_millis(100),
            giga_min: Duration::from_millis(1800),
            giga_max: Duration::from_millis(4000),
            giga_live_limit: 30 * 16_000,
        }
    }
}

/// Folds TinyASR stream updates like Ember: commits append, the partial replaces (an empty or
/// missing partial clears the provisional line).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveFold {
    committed: Vec<String>,
    partial: Option<String>,
}

impl LiveFold {
    /// Applies updates; true when the text changed.
    pub fn apply(&mut self, updates: Vec<TinyASRLiveUpdate>) -> bool {
        let before = (self.committed.len(), self.partial.clone());
        for u in updates {
            self.committed.extend(u.committed.into_iter().map(|s| s.text.trim().to_owned()).filter(|t| !t.is_empty()));
            self.partial = u.partial.map(|p| p.text.trim().to_owned()).filter(|t| !t.is_empty());
        }
        before != (self.committed.len(), self.partial.clone())
    }

    pub fn text(&self) -> String {
        let mut parts: Vec<&str> = self.committed.iter().map(String::as_str).collect();
        parts.extend(self.partial.as_deref());
        parts.join(" ")
    }
}

/// 7-bar level shift register fed with 16 kHz samples (level = `min(1, rms × 8)`, 1.1.0 formula).
pub(crate) struct LevelMeter {
    bars: [f32; LEVEL_BARS],
    sum_sq: f64,
    n: usize,
}

impl LevelMeter {
    pub(crate) fn new() -> Self {
        LevelMeter { bars: [LEVEL_REST; LEVEL_BARS], sum_sq: 0.0, n: 0 }
    }

    /// Feeds samples; returns the register after each completed window (at most one per call in
    /// practice — buffers are smaller than a window — the last one wins otherwise).
    pub(crate) fn feed(&mut self, samples: &[f32]) -> Option<[f32; LEVEL_BARS]> {
        let mut out = None;
        for chunk in samples.chunks(LEVEL_WINDOW) {
            let take = chunk.len().min(LEVEL_WINDOW - self.n);
            let (now, rest) = chunk.split_at(take);
            self.sum_sq += now.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>();
            self.n += now.len();
            if self.n == LEVEL_WINDOW {
                let rms = (self.sum_sq / self.n as f64).sqrt() as f32;
                self.bars.rotate_left(1);
                self.bars[LEVEL_BARS - 1] = (rms * 8.0).min(1.0);
                out = Some(self.bars);
                self.sum_sq = rest.iter().map(|&x| f64::from(x) * f64::from(x)).sum();
                self.n = rest.len();
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    None,
    Confirm,
    Cancel,
}

struct Ctl {
    request: Request,
    /// Open TinyASR stream: ✓/× terminate it at once (a blocked `push` returns).
    stream: Option<Arc<dyn LiveStream>>,
    /// Model load result (set by the loader thread).
    load: Option<Result<(), VoiceError>>,
}

struct Control {
    ctl: Mutex<Ctl>,
    cv: Condvar,
    recognizer: Option<Arc<dyn Recognizer>>,
    finished: AtomicBool,
}

impl Control {
    fn lock(&self) -> MutexGuard<'_, Ctl> {
        self.ctl.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn request(&self) -> Request {
        self.lock().request
    }

    fn set(&self, r: Request) {
        let stream = {
            let mut c = self.lock();
            if c.request == Request::Cancel || (c.request == Request::Confirm && r == Request::Confirm) {
                return;
            }
            c.request = r;
            c.stream.take()
        };
        if let Some(s) = stream {
            s.stop();
        }
        // Cut an in-flight live decode short (a final pass clears the flag before it runs).
        if let Some(r) = &self.recognizer {
            r.abort();
        }
        self.cv.notify_all();
    }
}

/// Handle of a running dictation (`ARCHITECTURE.md` §6.14).
#[derive(Clone)]
pub struct DictationHandle {
    control: Arc<Control>,
}

impl DictationHandle {
    /// ✓ / Enter: stop recording and run the final pass (waits for the model if it is still loading).
    pub fn confirm(&self) {
        self.control.set(Request::Confirm);
    }

    /// × / Esc / chat switch: stop recording, no final pass.
    pub fn cancel(&self) {
        self.control.set(Request::Cancel);
    }

    /// The session thread has ended (after its last event).
    pub fn is_finished(&self) -> bool {
        self.control.finished.load(Ordering::SeqCst)
    }

    /// A handle of a session that never started (voice input unavailable).
    pub(crate) fn inert() -> DictationHandle {
        DictationHandle {
            control: Arc::new(Control {
                ctl: Mutex::new(Ctl { request: Request::Cancel, stream: None, load: None }),
                cv: Condvar::new(),
                recognizer: None,
                finished: AtomicBool::new(true),
            }),
        }
    }
}

/// Everything one session needs (resolved by `SpeechService::start`).
pub(crate) struct SessionParams {
    pub model: &'static str,
    pub engine: TranscriptionEngine,
    pub language: Option<&'static str>,
    pub start_language: &'static str,
    pub recognizer: Arc<dyn Recognizer>,
    pub permission: Arc<dyn MicPermission>,
    pub audio: AudioSourceFactory,
    pub timing: SessionTiming,
    pub on: VoiceSink,
}

/// Sessions run strictly one after another app-wide: a new session's thread waits until the
/// previous (cancelled) one has stopped its capture and unloaded, so that unload never hits the new
/// session's model.
static RUN_LOCK: Mutex<()> = Mutex::new(());

fn log() -> kit_platform::log::Logger {
    kit_platform::log::Logger::new("speech")
}

pub(crate) fn spawn(p: SessionParams) -> DictationHandle {
    let control = Arc::new(Control {
        ctl: Mutex::new(Ctl { request: Request::None, stream: None, load: None }),
        cv: Condvar::new(),
        recognizer: Some(p.recognizer.clone()),
        finished: AtomicBool::new(false),
    });
    let handle = DictationHandle { control: control.clone() };
    let on = p.on.clone();
    let spawned = std::thread::Builder::new().name("sage-dictation".into()).spawn({
        let control = control.clone();
        move || {
            let _serial = RUN_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            run(&control, p);
            control.finished.store(true, Ordering::SeqCst);
        }
    });
    if let Err(e) = spawned {
        log().error(&format!("dictation thread: {e}"));
        control.finished.store(true, Ordering::SeqCst);
        on(VoiceEvent::Error(VoiceError::Microphone(e.to_string())));
        on(VoiceEvent::Phase(VoicePhase::Off));
    }
    handle
}

/// Shared capture buffer + level meter (the sink runs on the capture thread).
struct Capture {
    samples: Mutex<Vec<f32>>,
    meter: Mutex<LevelMeter>,
}

impl Capture {
    fn len(&self) -> usize {
        self.samples.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
    fn slice_from(&self, from: usize) -> Vec<f32> {
        let s = self.samples.lock().unwrap_or_else(|e| e.into_inner());
        s.get(from..).map(<[f32]>::to_vec).unwrap_or_default()
    }
    fn take(&self) -> Vec<f32> {
        std::mem::take(&mut *self.samples.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

fn run(control: &Arc<Control>, p: SessionParams) {
    let on = &p.on;
    let rec = &p.recognizer;
    let off = |e: Option<VoiceError>| {
        if let Some(e) = e {
            log().error(&format!("dictation failed: {}", e.detail()));
            on(VoiceEvent::Error(e));
        }
        on(VoiceEvent::Phase(VoicePhase::Off));
    };
    rec.begin_session();

    // 1. Permission (prompt only when not yet authorized; never on the main thread).
    if !p.permission.authorized() {
        on(VoiceEvent::Phase(VoicePhase::Permission));
        if !p.permission.request() {
            return off(Some(VoiceError::PermissionDenied));
        }
    }
    if control.request() == Request::Cancel {
        return off(None);
    }

    // 2. Capture.
    let capture = Arc::new(Capture { samples: Mutex::new(Vec::with_capacity(16_000 * 30)), meter: Mutex::new(LevelMeter::new()) });
    let sink: SampleSink = {
        let (capture, on) = (capture.clone(), on.clone());
        Arc::new(move |samples: &[f32]| {
            capture.samples.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(samples);
            let bars = capture.meter.lock().unwrap_or_else(|e| e.into_inner()).feed(samples);
            if let Some(bars) = bars {
                on(VoiceEvent::Level(bars));
            }
        })
    };
    let mut source = (p.audio)();
    if let Err(e) = source.start(sink) {
        source.stop();
        return off(Some(e));
    }
    on(VoiceEvent::Phase(VoicePhase::Listening));

    // 3. Load in parallel with recording.
    {
        let (loader, rec, model) = (control.clone(), rec.clone(), p.model);
        let spawned = std::thread::Builder::new().name("sage-dictation-load".into()).spawn(move || {
            let r = rec.ensure_loaded(model);
            loader.lock().load = Some(r);
            loader.cv.notify_all();
        });
        if let Err(e) = spawned {
            control.lock().load = Some(Err(VoiceError::ModelLoad(e.to_string())));
        }
    }

    // 4. Live loop until ✓ / ×.
    let mut live = LiveFold::default();
    let mut live_text = String::new();
    let mut live_dead = false;
    let mut stream: Option<Arc<dyn LiveStream>> = None;
    let mut fed = 0usize;
    let mut giga_next = Instant::now() + p.timing.giga_min;
    let mut giga_last = 0usize;
    let request = 'live: loop {
        let load_ok = {
            let c = control.lock();
            let c = if c.request == Request::None {
                control.cv.wait_timeout(c, p.timing.tick).unwrap_or_else(|e| e.into_inner()).0
            } else {
                c
            };
            if c.request != Request::None {
                break 'live c.request;
            }
            c.load.clone()
        };
        match load_ok {
            None => continue,
            Some(Err(e)) => {
                // Model cannot load (Intel TinyASR, missing files): stop now, nothing to wait for.
                source.stop();
                rec.unload();
                return off(Some(e));
            }
            Some(Ok(())) => {}
        }
        if live_dead {
            continue;
        }
        match p.engine {
            TranscriptionEngine::TinyASR => {
                let s = match &stream {
                    Some(s) => s.clone(),
                    None => match rec.open_live(p.language, p.start_language) {
                        Ok(Some(s)) => {
                            let mut c = control.lock();
                            if c.request != Request::None {
                                drop(c);
                                s.stop();
                                continue;
                            }
                            c.stream = Some(s.clone());
                            drop(c);
                            stream = Some(s.clone());
                            s
                        }
                        Ok(None) | Err(_) => {
                            log().error("tinyasr live stream unavailable; final pass only");
                            live_dead = true;
                            continue;
                        }
                    },
                };
                // Every captured sample once, including what was recorded before the stream opened.
                let pending = capture.slice_from(fed);
                for block in pending.chunks(LIVE_BLOCK) {
                    if control.request() != Request::None {
                        continue 'live;
                    }
                    match s.push(block) {
                        Ok(updates) => {
                            fed += block.len();
                            if live.apply(updates) {
                                live_text = live.text();
                                on(VoiceEvent::LiveText(live_text.clone()));
                            }
                        }
                        Err(e) => {
                            if control.request() == Request::None {
                                log().error(&format!("tinyasr live push failed: {e}; final pass only"));
                                live_dead = true;
                            }
                            continue 'live;
                        }
                    }
                }
            }
            TranscriptionEngine::GigaAM => {
                let total = capture.len();
                if Instant::now() < giga_next || total <= 16_000 || total <= giga_last || total > p.timing.giga_live_limit {
                    continue;
                }
                let samples = capture.slice_from(0);
                let total = samples.len();
                if AudioLevel::peak(&samples[giga_last.min(total)..]) <= SILENCE_PEAK {
                    giga_last = total;
                    continue;
                }
                giga_last = total;
                let t0 = Instant::now();
                let decoded = rec.decode(&samples, None, Decode::Live);
                if control.request() != Request::None {
                    continue;
                }
                giga_next = Instant::now() + t0.elapsed().clamp(p.timing.giga_min, p.timing.giga_max);
                match decoded {
                    Ok(text) if text != live_text && !text.is_empty() => {
                        live_text = text;
                        on(VoiceEvent::LiveText(live_text.clone()));
                    }
                    Ok(_) => {}
                    Err(e) => log().error(&format!("gigaam live decode failed: {}", e.detail())),
                }
            }
        }
    };

    // 5. Stop recording (no sink call after this).
    source.stop();
    if let Some(s) = stream.take() {
        s.stop();
    }
    if request == Request::Cancel {
        // Fix of bug 7: no final pass on cancel.
        rec.unload();
        return off(None);
    }

    // 6. Final pass.
    on(VoiceEvent::Phase(VoicePhase::Transcribing));
    let load = {
        let mut c = control.lock();
        while c.load.is_none() && c.request != Request::Cancel {
            c = control.cv.wait(c).unwrap_or_else(|e| e.into_inner());
        }
        if c.request == Request::Cancel {
            drop(c);
            rec.unload();
            return off(None);
        }
        c.load.clone().unwrap_or(Ok(()))
    };
    let samples = capture.take();
    let result = match load {
        Err(e) => Err(e),
        Ok(()) if samples.len() <= MIN_SAMPLES => Ok(String::new()),
        Ok(()) => rec.decode(&samples, p.language, Decode::Final),
    };
    if control.request() == Request::Cancel {
        rec.unload();
        return off(None);
    }
    log().notice(&format!(
        "dictation final: {} samples, live {} chars, final {}",
        samples.len(),
        live_text.chars().count(),
        match &result {
            Ok(t) => format!("{} chars", t.chars().count()),
            Err(e) => format!("error {}", e.detail()),
        }
    ));
    rec.unload();
    match result {
        Ok(text) if !text.is_empty() => on(VoiceEvent::Final(text)),
        // The final pass failed or found nothing but the live text did: keep what the user saw.
        Ok(_) | Err(_) if !live_text.is_empty() => on(VoiceEvent::Final(live_text)),
        Ok(_) => on(VoiceEvent::Final(String::new())),
        Err(e) => return off(Some(e)),
    }
    off(None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use kit_asr::TranscriptSegment;

    fn upd(committed: &[&str], partial: Option<&str>) -> TinyASRLiveUpdate {
        TinyASRLiveUpdate {
            committed: committed.iter().map(|t| TranscriptSegment::new(*t, 0.0, 0.0)).collect(),
            partial: partial.map(|p| TranscriptSegment::new(p, 0.0, 0.0)),
        }
    }

    #[test]
    fn live_fold_appends_commits_and_replaces_partial() {
        let mut f = LiveFold::default();
        assert!(f.apply(vec![upd(&[], Some("при"))]));
        assert_eq!(f.text(), "при");
        assert!(f.apply(vec![upd(&["привет"], Some("как"))]));
        assert_eq!(f.text(), "привет как");
        assert!(!f.apply(vec![upd(&[], Some("как"))]));
        assert!(f.apply(vec![upd(&[], Some(""))]));
        assert_eq!(f.text(), "привет");
        assert!(f.apply(vec![upd(&["дела"], None), upd(&[], Some("ну"))]));
        assert_eq!(f.text(), "привет дела ну");
    }

    #[test]
    fn level_meter_uses_1_1_0_formula_and_shifts() {
        let mut m = LevelMeter::new();
        assert_eq!(m.feed(&[0.05; LEVEL_WINDOW - 1]), None);
        let bars = m.feed(&[0.05; 1]).unwrap();
        assert_eq!(bars[..6], [LEVEL_REST; 6]);
        assert!((bars[6] - 0.4).abs() < 1e-5, "{bars:?}");
        let bars = m.feed(&[1.0; LEVEL_WINDOW]).unwrap();
        assert_eq!(bars[6], 1.0);
        assert!((bars[5] - 0.4).abs() < 1e-5);
        // Remainders carry over to the next window.
        assert_eq!(m.feed(&[0.0; 100]), None);
        assert!(m.feed(&[0.0; LEVEL_WINDOW]).is_some());
    }
}

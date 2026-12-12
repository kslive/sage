//! Shared test fixtures: scratch defaults suite, temp model root with "installed" models (no
//! network), a scripted recognizer and an event pump standing in for the main thread.
#![allow(dead_code, unused_imports)]

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kit_asr::{TinyAsrHelper, TranscriptionCatalog};
use kit_platform::prefs::Defaults;
use sage_core::test_support::{clear_suite, install_identity};
use sage_speech::{
    AudioSourceFactory, Deliver, DictationModel, FixedMicPermission, FixtureSource, SpeechBackends, SpeechPrefs,
    SpeechService, VoiceAction, VoiceEvent, asr_config,
};

pub const TINY: &str = TranscriptionCatalog::TINY_ASR_ID;
pub const GIGA: &str = TranscriptionCatalog::GIGAAM_ID;

/// A scratch defaults suite shared with the service; [`Suite::drop`] empties and removes it.
pub struct Suite {
    pub name: String,
    pub defaults: Arc<Defaults>,
}

impl Suite {
    pub fn new(tag: &str) -> Suite {
        install_identity();
        let name = format!("dev.kslive.sage.tests.speech-{tag}.{}", std::process::id() as u64 * 1_000_003 + unique());
        Suite { defaults: Arc::new(Defaults::suite(&name).expect("scratch suite")), name }
    }
    pub fn settings(&self) -> sage_core::settings::SettingsOn<'_> {
        sage_core::settings::SettingsOn::new(&self.defaults)
    }
    pub fn prefs(&self) -> SpeechPrefs {
        SpeechPrefs::Suite(self.defaults.clone())
    }
}

fn unique() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl Drop for Suite {
    fn drop(&mut self) {
        clear_suite(&self.name, &self.defaults);
    }
}

pub use sage_speech::testing::{FakeHandle, FakeRecognizer, fast_timing, tone, update};

pub fn install_giga(root: &Path) {
    sage_speech::testing::install_giga(root).unwrap();
}

pub fn install_tiny(root: &Path) {
    sage_speech::testing::install_tiny(root, &TinyAsrHelper::EMBER_V1_7_1).unwrap();
}

pub struct Rig {
    pub suite: Suite,
    pub root: tempfile::TempDir,
    pub rec: Arc<FakeRecognizer>,
    pub service: SpeechService,
    pub model: DictationModel,
    pub rx: Receiver<(u64, VoiceEvent)>,
    pub deliver: Deliver,
    pub actions: Vec<VoiceAction>,
    pub events: Vec<VoiceEvent>,
}

pub struct RigOptions {
    pub model: &'static str,
    pub authorized: bool,
    pub grant: bool,
    pub audio: AudioSourceFactory,
}

impl Default for RigOptions {
    fn default() -> Self {
        RigOptions {
            model: TINY,
            authorized: true,
            grant: true,
            audio: FixtureSource::factory(tone(1.0, 0.05), Some(Duration::from_millis(2))),
        }
    }
}

impl Rig {
    pub fn new(tag: &str, rec: FakeRecognizer, o: RigOptions) -> Rig {
        let suite = Suite::new(tag);
        let root = tempfile::tempdir().unwrap();
        install_tiny(root.path());
        install_giga(root.path());
        suite.settings().set_speech_model(o.model);
        let rec = Arc::new(rec);
        let service = SpeechService::with_backends(
            asr_config(root.path(), true),
            suite.prefs(),
            SpeechBackends {
                recognizer: Some(Arc::new(FakeHandle(rec.clone()))),
                audio: o.audio,
                permission: Arc::new(FixedMicPermission { authorized: o.authorized, grant: o.grant }),
                timing: fast_timing(),
            },
        );
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let deliver: Deliver = Arc::new(move |id, ev| {
            let _ = tx.lock().unwrap().send((id, ev));
        });
        Rig { suite, root, rec, service, model: DictationModel::new(), rx, deliver, actions: Vec::new(), events: Vec::new() }
    }

    pub fn start(&mut self, input: &str) -> bool {
        self.model.start(&self.service, input, self.deliver.clone())
    }

    /// Main-thread pump: applies delivered events until `cond` holds (panics after 5 s).
    pub fn pump_until(&mut self, what: &str, cond: impl Fn(&Rig) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cond(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "timed out waiting for {what}; events {:?}; actions {:?}", self.events, self.actions);
            if let Ok((id, ev)) = self.rx.recv_timeout(left.min(Duration::from_millis(20))) {
                self.events.push(ev.clone());
                let acts = self.model.handle(id, ev);
                self.actions.extend(acts);
            }
        }
    }

    /// Waits for Listening, then lets the fixture record for a while (> 0.1 s of audio).
    pub fn listen(&mut self) {
        self.pump_until("listening", |r| r.model.recording_start.is_some());
        std::thread::sleep(Duration::from_millis(60));
    }

    /// Drains whatever arrives within `d`.
    pub fn settle(&mut self, d: Duration) {
        let end = Instant::now() + d;
        while let Ok((id, ev)) = self.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {
            self.events.push(ev.clone());
            let acts = self.model.handle(id, ev);
            self.actions.extend(acts);
        }
    }

    pub fn wait_session_end(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.service.has_in_flight_work() {
            assert!(Instant::now() < deadline, "session thread did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

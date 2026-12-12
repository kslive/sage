//! Real engines, recorded audio only (no microphone, no speakers, no prompt). Ignored by default:
//! they need the downloaded models in `$SAGE_SPEECH_LAB/root/models/{tinyasr,gigaam}`.
//!
//! - `real_download_honest_progress` downloads each missing model ONCE into the lab root through
//!   `SpeechService::download` and checks the progress is honest bytes (monotonic, many in-flight
//!   steps, X / Y label) — run it first; later runs find the models and skip (never re-download;
//!   copy the lab with `cp -c` for other roots).
//! - `*_through_session` feed `say` WAV fixtures (`tests/fixtures/*.wav`, made with
//!   `say -o … --data-format=LEI16@16000`) through the SAME session path the microphone uses
//!   (FixtureSource → capture → TinyASR live stream / GigaAM window → ✓ final pass) and compare the
//!   final text with `tests/golden/*.txt` (`SAGE_SPEECH_BLESS=1` rewrites them).
//!
//! `SAGE_SPEECH_LAB=$HOME/sage-rs-lab.noindex/SageVoice cargo test -p sage-speech --test engines -- --ignored --test-threads=1`

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::*;
use sage_speech::{
    FixtureSource, ModelDownloadState, RowState, Selection, SpeechBackends, SpeechLanguage, SpeechService, VoiceAction,
    VoiceEvent, VoicePhase, asr_config,
};

fn lab_root() -> PathBuf {
    let lab = std::env::var_os("SAGE_SPEECH_LAB").expect("set SAGE_SPEECH_LAB to the lab dir");
    PathBuf::from(lab).join("root")
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn golden(name: &str, actual: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name);
    if std::env::var_os("SAGE_SPEECH_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!("{actual}\n")).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("missing golden {path:?} (bless first)"));
    assert_eq!(actual, expected.trim_end_matches('\n'), "golden {name}");
}

#[test]
#[ignore]
fn real_download_honest_progress() {
    let suite = Suite::new("download");
    let root = lab_root();
    std::fs::create_dir_all(&root).unwrap();
    let svc = SpeechService::with_backends(
        asr_config(&root, true),
        suite.prefs(),
        SpeechBackends::fixture(FixtureSource::factory(tone(0.1, 0.0), None)),
    );
    for id in [TINY, GIGA] {
        if svc.transcription().is_downloaded(id) {
            eprintln!("{id}: already in the lab root — not downloading again");
            continue;
        }
        let samples: Arc<Mutex<Vec<(Duration, u64, u64)>>> = Arc::default();
        let t0 = Instant::now();
        let _obs = svc.observe(Arc::new({
            let (samples, svc) = (samples.clone(), svc.transcription().clone());
            move || {
                // Observer runs under the kit lock: hop off it before reading the service.
                let (samples, svc) = (samples.clone(), svc.clone());
                std::thread::spawn(move || {
                    if let Some(ModelDownloadState::Downloading(p)) = svc.states().get(id) {
                        samples.lock().unwrap().push((t0.elapsed(), p.done_bytes, p.total_bytes));
                    }
                });
            }
        }));
        svc.download(id);
        let deadline = Instant::now() + Duration::from_secs(900);
        loop {
            match svc.states().get(id) {
                Some(ModelDownloadState::Ready) => break,
                Some(ModelDownloadState::Failed(e)) => panic!("{id} failed: {e}"),
                _ => {}
            }
            assert!(Instant::now() < deadline, "{id} download timed out");
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut s = samples.lock().unwrap().clone();
        s.sort_by_key(|x| x.0);
        let size = dir_size(&root.join("models"), id);
        eprintln!("{id}: {} progress events in {:.1}s, {} bytes on disk", s.len(), t0.elapsed().as_secs_f64(), size);
        for (t, done, total) in s.iter().step_by((s.len() / 12).max(1)) {
            let label = RowState::Downloading { done: *done, total: *total }
                .progress_label(sage_core::localization::AppLanguage::Ru)
                .unwrap();
            eprintln!("  {:>5.1}s  {label}", t.as_secs_f64());
        }
        assert!(s.windows(2).all(|w| w[1].1 >= w[0].1), "{id}: progress never steps back");
        let distinct: std::collections::BTreeSet<u64> = s.iter().map(|x| x.1).filter(|d| *d > 0).collect();
        assert!(distinct.len() >= 3, "{id}: in-flight bytes are reported ({} distinct values)", distinct.len());
        assert!(s.iter().all(|x| x.1 <= x.2), "{id}: done ≤ total");
        assert!(svc.transcription().is_downloaded(id));
    }
}

fn dir_size(models: &Path, id: &str) -> u64 {
    let dir = if id == TINY { models.join("tinyasr").join(id) } else { models.join("gigaam").join(id) };
    std::fs::read_dir(dir).map(|it| it.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
}

struct Outcome {
    live: Vec<String>,
    actions: Vec<VoiceAction>,
}

/// One dictation through the production session path with the real recognizer.
fn dictate(tag: &str, model: &'static str, wav: &str, lang: SpeechLanguage, wait_live: bool) -> Outcome {
    let suite = Suite::new(tag);
    suite.settings().set_speech_model(model);
    let samples = Arc::new(kit_asr::load_samples_16k(&fixture(wav)));
    assert!(samples.len() > 16_000, "fixture {wav} loaded");
    // 4× real time: 1600-sample (0.1 s) blocks every 25 ms.
    let svc = SpeechService::with_backends(
        asr_config(&lab_root(), true),
        suite.prefs(),
        SpeechBackends::fixture(FixtureSource::factory(samples.clone(), Some(Duration::from_millis(25)))),
    );
    assert_eq!(svc.selection(), Selection::Model(model));
    assert!(svc.available(), "{model} must be downloaded in the lab root (run real_download_honest_progress)");
    let (tx, rx) = std::sync::mpsc::channel::<(u64, VoiceEvent)>();
    let tx = Mutex::new(tx);
    let mut m = sage_speech::DictationModel::new();
    assert!(m.start_with(&svc, lang, "", Arc::new(move |id, ev| {
        let _ = tx.lock().unwrap().send((id, ev));
    })));
    // Confirm only once the fixture is fully captured: level readings stopped for 400 ms.
    let mut last_level: Option<Instant> = None;
    let t0 = Instant::now();
    let mut out = Outcome { live: Vec::new(), actions: Vec::new() };
    let mut confirmed = false;
    let deadline = t0 + Duration::from_secs(60);
    while m.phase != VoicePhase::Off || !confirmed {
        assert!(Instant::now() < deadline, "{tag}: session timed out; live {:?}", out.live);
        let fed = last_level.is_some_and(|t| t.elapsed() > Duration::from_millis(400));
        if !confirmed && fed && (!wait_live || !out.live.is_empty()) {
            m.confirm();
            confirmed = true;
        }
        if let Ok((id, ev)) = rx.recv_timeout(Duration::from_millis(20)) {
            match &ev {
                VoiceEvent::LiveText(t) => out.live.push(t.clone()),
                VoiceEvent::Level(_) => last_level = Some(Instant::now()),
                _ => {}
            }
            out.actions.extend(m.handle(id, ev));
        }
    }
    let wait = Instant::now() + Duration::from_secs(10);
    while svc.has_in_flight_work() && Instant::now() < wait {
        std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!("{tag}: {} live updates, last {:?}; actions {:?}", out.live.len(), out.live.last(), out.actions);
    out
}

fn sent(o: &Outcome) -> String {
    match o.actions.as_slice() {
        [VoiceAction::Send(t)] => t.clone(),
        other => panic!("expected one Send, got {other:?}"),
    }
}

#[test]
#[ignore]
fn tinyasr_ru_through_session() {
    let o = dictate("tiny-ru", TINY, "ru.wav", SpeechLanguage::Ru, false);
    assert!(!o.live.is_empty(), "stream partials arrive while recording");
    golden("tinyasr_ru.txt", &sent(&o));
}

#[test]
#[ignore]
fn tinyasr_en_through_session() {
    let o = dictate("tiny-en", TINY, "en.wav", SpeechLanguage::En, false);
    assert!(!o.live.is_empty());
    golden("tinyasr_en.txt", &sent(&o));
}

#[test]
#[ignore]
fn tinyasr_uk_auto_through_session() {
    let o = dictate("tiny-uk", TINY, "uk.wav", SpeechLanguage::Auto, false);
    assert!(!o.live.is_empty());
    golden("tinyasr_uk_auto.txt", &sent(&o));
}

#[test]
#[ignore]
fn gigaam_ru_through_session() {
    let o = dictate("giga-ru", GIGA, "ru.wav", SpeechLanguage::Interface, true);
    assert!(!o.live.is_empty(), "growing-window live text");
    golden("gigaam_ru.txt", &sent(&o));
}

#[test]
#[ignore]
fn intel_path_uses_gigaam() {
    kit_platform::hw::with_apple_silicon(false, || {
        let suite = Suite::new("intel-engine");
        let svc = SpeechService::with_backends(
            asr_config(&lab_root(), true),
            suite.prefs(),
            SpeechBackends::fixture(FixtureSource::factory(tone(0.1, 0.0), None)),
        );
        assert_eq!(svc.selection(), Selection::Model(GIGA));
        assert!(svc.available());
        assert!(!svc.rows().models[0].available);
    });
}

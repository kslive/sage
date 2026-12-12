//! Mic availability without relaunch (fix of 1.1.0 bug 1), persisted «off» (bug 2), rows for
//! Settings/Onboarding, delete fallback, Intel path. Real kit `TranscriptionService` over a temp root
//! with locally "installed" models — no network.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use kit_asr::AsrError;
use kit_platform::hw::with_apple_silicon;
use sage_speech::{RowState, Selection, SpeechBackends, SpeechLanguage, SpeechService, asr_config};

fn service(suite: &Suite, root: &std::path::Path) -> SpeechService {
    SpeechService::with_backends(
        asr_config(root, true),
        suite.prefs(),
        SpeechBackends::fixture(sage_speech::FixtureSource::factory(tone(0.1, 0.0), None)),
    )
}

fn wait(what: &str, cond: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn availability_follows_selection_download_and_delete_without_relaunch() {
    let suite = Suite::new("avail");
    let root = tempfile::tempdir().unwrap();
    suite.settings().set_speech_model(GIGA);
    let svc = service(&suite, root.path());
    let fired = Arc::new(AtomicUsize::new(0));
    let _obs = svc.observe(Arc::new({
        let fired = fired.clone();
        move || {
            fired.fetch_add(1, Ordering::SeqCst);
        }
    }));
    assert!(!svc.available(), "selected but not downloaded → mic hidden");

    // Model appears on disk (download finished) → a state refresh flips availability, observers fire.
    install_giga(root.path());
    svc.transcription().refresh_states();
    assert!(svc.available());
    assert!(fired.load(Ordering::SeqCst) >= 1);

    // «Off» persists (bug 2) and hides the mic immediately.
    let before = fired.load(Ordering::SeqCst);
    svc.select(Selection::Off);
    assert_eq!(suite.settings().speech_model().as_deref(), Some("off"));
    assert!(!svc.available());
    assert!(fired.load(Ordering::SeqCst) > before, "selection change notifies");
    let svc2 = service(&suite, root.path());
    assert_eq!(svc2.selection(), Selection::Off, "off survives a relaunch");

    svc.select(Selection::Model(GIGA));
    assert!(svc.available());
    // Delete the selected model → mic disappears at once; no other model → selection kept.
    svc.delete(GIGA);
    assert!(!svc.available());
    assert_eq!(svc.selection(), Selection::Model(GIGA));
}

#[test]
fn deleting_selected_model_falls_back_to_other_downloaded_one() {
    with_apple_silicon(true, || {
        let suite = Suite::new("fallback");
        let root = tempfile::tempdir().unwrap();
        install_giga(root.path());
        install_tiny(root.path());
        suite.settings().set_speech_model(GIGA);
        let svc = service(&suite, root.path());
        assert!(svc.available());
        svc.delete(GIGA);
        assert_eq!(svc.selection(), Selection::Model(TINY));
        assert!(svc.available());
    });
}

#[test]
fn rows_describe_settings_and_onboarding() {
    with_apple_silicon(true, || {
        let suite = Suite::new("rows");
        let root = tempfile::tempdir().unwrap();
        install_giga(root.path());
        let svc = service(&suite, root.path());
        let rows = svc.rows();
        assert_eq!(rows.models.len(), 2);
        let (tiny, giga) = (&rows.models[0], &rows.models[1]);
        assert_eq!((tiny.spec.id, tiny.recommended, tiny.available, tiny.selected), (TINY, true, true, true));
        assert_eq!(tiny.state, RowState::Absent);
        assert_eq!((giga.spec.id, giga.recommended, giga.selected), (GIGA, false, false));
        assert_eq!(giga.state, RowState::Ready);
        assert!(!rows.off_selected && !rows.voice_available);
        assert_eq!(rows.language, SpeechLanguage::Interface);
        svc.set_language(SpeechLanguage::Ru);
        assert_eq!(svc.rows().language, SpeechLanguage::Ru);
    });
}

#[test]
fn intel_dims_tinyasr_and_defaults_to_gigaam() {
    with_apple_silicon(false, || {
        let suite = Suite::new("intel");
        let root = tempfile::tempdir().unwrap();
        install_tiny(root.path());
        let svc = service(&suite, root.path());
        assert_eq!(svc.selection(), Selection::Model(GIGA));
        let rows = svc.rows();
        assert!(!rows.models[0].available && rows.models[1].recommended);
        // A TinyASR selection copied from an Apple Silicon Mac: mic hidden even if files exist.
        svc.select(Selection::Model(TINY));
        assert!(!svc.available());
        svc.download(TINY);
        assert_eq!(svc.rows().models[0].state, RowState::Failed(AsrError::NeedsAppleSilicon));
        let text = sage_speech::failure_text(&AsrError::NeedsAppleSilicon, sage_core::localization::AppLanguage::Ru);
        assert!(text.contains("Apple Silicon"));
    });
}

#[test]
fn download_progress_label_is_bytes_in_app_language() {
    use sage_core::localization::AppLanguage;
    let s = RowState::Downloading { done: 12_300_000, total: 37_000_000 };
    assert_eq!(s.progress_label(AppLanguage::Ru).unwrap(), "12,3 МБ / 37 МБ");
    assert_eq!(s.progress_label(AppLanguage::En).unwrap(), "12.3 MB / 37 MB");
    assert_eq!(RowState::Ready.progress_label(AppLanguage::Ru), None);
}

#[test]
fn unavailable_start_yields_off_and_inert_handle() {
    let suite = Suite::new("inert");
    let root = tempfile::tempdir().unwrap();
    suite.settings().set_speech_model("off");
    let svc = service(&suite, root.path());
    let got = Arc::new(std::sync::Mutex::new(Vec::new()));
    let h = svc.start(SpeechLanguage::Interface, Arc::new({
        let got = got.clone();
        move |e| got.lock().unwrap().push(e)
    }));
    assert!(h.is_finished());
    h.confirm();
    h.cancel();
    assert_eq!(*got.lock().unwrap(), vec![sage_speech::VoiceEvent::Phase(sage_speech::VoicePhase::Off)]);
    wait("no work", || !svc.has_in_flight_work());
}

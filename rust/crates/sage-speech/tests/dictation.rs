//! Dictation state machine with a scripted recognizer and recorded (synthetic) audio — no
//! microphone, no permission prompt. Ports `ChatViewModelTests.swift:207-300` (voice) and adds one
//! case per deliberate fix of spec 04 §11.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use sage_core::localization::Key;
use sage_speech::{FixtureSource, MIC_PRIVACY_URL, VoiceAction, VoiceError, VoiceEvent, VoicePhase};

fn toast(key: Key) -> impl Fn(&VoiceAction) -> bool {
    move |a| matches!(a, VoiceAction::Toast { text, .. } if *text == key)
}

#[test]
fn happy_path_live_text_then_confirm_sends() {
    let rec = FakeRecognizer::new(true);
    *rec.live.lock().unwrap() = vec![update(&[], Some("прив")), update(&["привет"], Some("sage"))];
    *rec.final_result.lock().unwrap() = Ok("привет sage".into());
    let mut r = Rig::new("happy", rec, RigOptions::default());
    assert!(r.service.available());
    assert!(r.start(""));
    assert_eq!(r.model.phase, VoicePhase::Listening, "authorized → no «Requesting access» flash");
    r.pump_until("live text", |r| r.model.live_text == "привет sage");
    assert!(r.model.recording_start.is_some(), "timer starts on Listening");
    assert!(r.actions.is_empty(), "live text never touches the hidden composer (bug 3)");
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert_eq!(r.actions, vec![VoiceAction::Send("привет sage".into())]);
    assert!(r.events.contains(&VoiceEvent::Phase(VoicePhase::Transcribing)));
    assert!(r.model.recording_start.is_none() && r.model.live_text.is_empty());
    r.wait_session_end();
    let calls = r.rec.calls();
    assert!(calls.contains(&format!("load {TINY}")));
    assert!(calls.contains(&"open_live Some(\"en\") en".to_string()), "{calls:?}");
    assert!(calls.contains(&"decode-final Some(\"en\")".to_string()));
    assert_eq!(calls.last().unwrap(), "unload", "model unloaded after every session (1.1.0 parity)");
}

#[test]
fn listening_sets_timer_and_levels() {
    let mut r = Rig::new("levels", FakeRecognizer::new(true), RigOptions::default());
    r.start("");
    r.pump_until("levels", |r| r.model.levels[6] > 0.12);
    // tone amplitude 0.05 → rms 0.0354 × 8 ≈ 0.283 (1.1.0 formula).
    assert!((r.model.levels[6] - 0.283).abs() < 0.01, "{:?}", r.model.levels);
    assert!(r.model.recording_start.is_some());
    let label = r.model.timer_label(Instant::now() + Duration::from_secs(75));
    assert_eq!(label, "1:15");
    assert_eq!(r.model.cancel(), Some(String::new()));
    assert_eq!(r.model.phase, VoicePhase::Off);
    r.wait_session_end();
}

#[test]
fn confirm_merges_with_typed_prefix_without_duplication() {
    let rec = FakeRecognizer::new(true);
    *rec.live.lock().unwrap() = vec![update(&[], Some("прив"))];
    *rec.final_result.lock().unwrap() = Ok("привет".into());
    let mut r = Rig::new("prefix", rec, RigOptions::default());
    r.start("заметка");
    r.pump_until("partial", |r| r.model.live_text == "прив");
    std::thread::sleep(Duration::from_millis(60));
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert_eq!(r.actions, vec![VoiceAction::Send("заметка привет".into())]);
    r.wait_session_end();
}

#[test]
fn stop_without_confirm_puts_text_into_input() {
    let rec = FakeRecognizer::new(true);
    *rec.final_result.lock().unwrap() = Ok("готово".into());
    let mut r = Rig::new("stop", rec, RigOptions::default());
    r.start("x");
    r.listen();
    // Mic button while recording (1.1.0 toggleVoice → stopVoice): transcribe, no auto-send.
    assert!(r.model.toggle(&r.service, "x", r.deliver.clone()));
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert_eq!(r.actions, vec![VoiceAction::SetInput("x готово".into())]);
    r.wait_session_end();
}

#[test]
fn cancel_restores_typed_text_and_skips_final_pass() {
    let rec = FakeRecognizer::new(true);
    *rec.live.lock().unwrap() = vec![update(&[], Some("прив"))];
    *rec.final_result.lock().unwrap() = Ok("распознано".into());
    let mut r = Rig::new("cancel", rec, RigOptions::default());
    r.start("заметка");
    r.pump_until("partial", |r| r.model.live_text == "прив");
    assert_eq!(r.model.cancel(), Some("заметка".into()));
    assert_eq!(r.model.phase, VoicePhase::Off);
    assert!(r.model.recording_start.is_none());
    r.wait_session_end();
    r.settle(Duration::from_millis(50));
    assert!(r.actions.is_empty(), "late events of a cancelled session are ignored: {:?}", r.actions);
    let calls = r.rec.calls();
    assert!(!calls.iter().any(|c| c.starts_with("decode-final")), "bug 7: no final pass on cancel: {calls:?}");
    assert!(calls.contains(&"stream-stop".to_string()) && calls.contains(&"unload".to_string()));
}

#[test]
fn empty_transcript_does_not_send_pre_typed_text() {
    let rec = FakeRecognizer::new(true);
    *rec.final_result.lock().unwrap() = Ok("   ".into());
    let mut r = Rig::new("empty", rec, RigOptions::default());
    r.start("заметка");
    r.listen();
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert!(!r.actions.iter().any(|a| matches!(a, VoiceAction::Send(_))), "bug 6: {:?}", r.actions);
    assert!(r.actions.contains(&VoiceAction::SetInput("заметка".into())));
    assert!(r.actions.iter().any(toast(Key::ToastVoiceEmpty)));
    r.wait_session_end();
}

#[test]
fn empty_transcript_without_prefix_sends_nothing() {
    let mut r = Rig::new("empty2", FakeRecognizer::new(true), RigOptions::default());
    r.start("");
    r.listen();
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert!(!r.actions.iter().any(|a| matches!(a, VoiceAction::Send(_))));
    r.wait_session_end();
}

#[test]
fn unavailable_is_noop() {
    let rec = FakeRecognizer::new(true);
    let mut r = Rig::new("unavail", rec, RigOptions { model: "off", ..RigOptions::default() });
    assert!(!r.service.available());
    assert!(!r.start("текст"));
    assert_eq!(r.model.phase, VoicePhase::Off);
    assert!(r.rec.calls().is_empty());
}

#[test]
fn permission_denied_shows_toast_with_settings_link() {
    let o = RigOptions { authorized: false, grant: false, ..RigOptions::default() };
    let mut r = Rig::new("denied", FakeRecognizer::new(true), o);
    r.start("abc");
    assert_eq!(r.model.phase, VoicePhase::Permission, "not authorized → «Requesting microphone access…»");
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    let t = r.actions.iter().find(|a| matches!(a, VoiceAction::Toast { .. })).expect("bug 8: toast");
    assert_eq!(
        *t,
        VoiceAction::Toast { text: Key::ToastMicDenied, error: true, action: Some((Key::ToastMicOpenSettings, MIC_PRIVACY_URL)) }
    );
    assert!(r.actions.contains(&VoiceAction::SetInput("abc".into())));
    r.wait_session_end();
    assert!(!r.rec.calls().iter().any(|c| c.starts_with("load")), "no load without the mic");
}

#[test]
fn permission_granted_on_prompt_goes_to_listening() {
    let o = RigOptions { authorized: false, grant: true, ..RigOptions::default() };
    let mut r = Rig::new("granted", FakeRecognizer::new(true), o);
    r.start("");
    r.pump_until("listening", |r| r.model.phase == VoicePhase::Listening);
    assert!(r.events.first() == Some(&VoiceEvent::Phase(VoicePhase::Permission)));
    r.model.cancel();
    r.wait_session_end();
}

#[test]
fn confirm_before_model_loaded_waits_instead_of_dropping_audio() {
    let mut rec = FakeRecognizer::new(true);
    rec.load_delay = Duration::from_millis(400);
    *rec.final_result.lock().unwrap() = Ok("не потерялось".into());
    let mut r = Rig::new("early", rec, RigOptions::default());
    r.start("");
    r.pump_until("listening", |r| r.model.recording_start.is_some());
    std::thread::sleep(Duration::from_millis(100));
    r.model.confirm();
    r.pump_until("transcribing", |r| r.model.phase == VoicePhase::Transcribing);
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert_eq!(r.actions, vec![VoiceAction::Send("не потерялось".into())], "bug 4");
    assert!(r.rec.final_samples.lock().unwrap().unwrap() > 1600);
    r.wait_session_end();
}

#[test]
fn model_load_failure_reports_and_turns_off() {
    let mut rec = FakeRecognizer::new(true);
    rec.load_result = Err(VoiceError::ModelLoad("gigaam load failed".into()));
    let mut r = Rig::new("loadfail", rec, RigOptions::default());
    r.start("p");
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off && !r.actions.is_empty());
    assert!(r.actions.iter().any(toast(Key::ToastVoiceModelFailed)));
    assert!(r.actions.contains(&VoiceAction::SetInput("p".into())));
    r.wait_session_end();
}

#[test]
fn final_pass_failure_falls_back_to_live_text() {
    let rec = FakeRecognizer::new(true);
    *rec.live.lock().unwrap() = vec![update(&["живой текст"], None)];
    *rec.final_result.lock().unwrap() = Err(VoiceError::Recognition("helper exited".into()));
    let mut r = Rig::new("fallback", rec, RigOptions::default());
    r.start("");
    r.pump_until("live", |r| r.model.live_text == "живой текст");
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert_eq!(r.actions, vec![VoiceAction::Send("живой текст".into())]);
    r.wait_session_end();
}

#[test]
fn final_pass_failure_without_live_text_shows_error() {
    let rec = FakeRecognizer::new(true);
    *rec.final_result.lock().unwrap() = Err(VoiceError::Recognition("helper exited".into()));
    let mut r = Rig::new("finalfail", rec, RigOptions::default());
    r.start("");
    r.listen();
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert!(r.actions.iter().any(toast(Key::ToastVoiceFailed)));
    assert!(!r.actions.iter().any(|a| matches!(a, VoiceAction::Send(_))));
    r.wait_session_end();
}

#[test]
fn too_short_capture_is_empty_without_decoding() {
    let o = RigOptions { audio: FixtureSource::factory(tone(0.05, 0.3), None), ..RigOptions::default() };
    let mut r = Rig::new("short", FakeRecognizer::new(true), o);
    r.start("");
    r.pump_until("listening", |r| r.model.recording_start.is_some());
    std::thread::sleep(Duration::from_millis(50));
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert!(r.actions.iter().any(toast(Key::ToastVoiceEmpty)));
    r.wait_session_end();
    assert!(!r.rec.calls().iter().any(|c| c.starts_with("decode-final")));
}

#[test]
fn gigaam_growing_window_live_text() {
    let mut rec = FakeRecognizer::new(false);
    rec.live_decode = "привет мир".into();
    *rec.final_result.lock().unwrap() = Ok("привет мир".into());
    let o = RigOptions { model: GIGA, audio: FixtureSource::factory(tone(2.0, 0.2), None), ..RigOptions::default() };
    let mut r = Rig::new("giga", rec, o);
    r.start("");
    r.pump_until("giga live", |r| r.model.live_text == "привет мир");
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    assert_eq!(r.actions, vec![VoiceAction::Send("привет мир".into())]);
    r.wait_session_end();
    let calls = r.rec.calls();
    assert!(calls.contains(&"decode-live".to_string()));
    assert!(calls.contains(&"decode-final Some(\"en\")".to_string()), "{calls:?}");
}

#[test]
fn gigaam_skips_silent_windows() {
    let mut rec = FakeRecognizer::new(false);
    rec.live_decode = "x".into();
    let o = RigOptions { model: GIGA, audio: FixtureSource::factory(tone(2.0, 0.001), None), ..RigOptions::default() };
    let mut r = Rig::new("gigasilent", rec, o);
    r.start("");
    r.pump_until("listening", |r| r.model.recording_start.is_some());
    std::thread::sleep(Duration::from_millis(300));
    r.model.cancel();
    r.wait_session_end();
    assert!(!r.rec.calls().contains(&"decode-live".to_string()), "peak < 0.02 → no live decode");
}

#[test]
fn recognition_language_is_read_at_session_start() {
    let rec = FakeRecognizer::new(true);
    *rec.final_result.lock().unwrap() = Ok("слава".into());
    let mut r = Rig::new("lang", rec, RigOptions::default());
    r.service.set_language(sage_speech::SpeechLanguage::Uk);
    r.start("");
    r.listen();
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    r.wait_session_end();
    let calls = r.rec.calls();
    assert!(calls.contains(&"decode-final Some(\"uk\")".to_string()), "{calls:?}");
    r.service.set_language(sage_speech::SpeechLanguage::Auto);
    r.rec.calls.lock().unwrap().clear();
    r.start("");
    r.listen();
    r.model.confirm();
    r.pump_until("off", |r| r.model.phase == VoicePhase::Off);
    r.wait_session_end();
    assert!(r.rec.calls().contains(&"decode-final None".to_string()));
}

#[test]
fn new_session_cancels_previous_one() {
    let rec = FakeRecognizer::new(true);
    let mut r = Rig::new("two", rec, RigOptions::default());
    r.start("a");
    r.pump_until("listening", |r| r.model.recording_start.is_some());
    // Another chat panel starts dictating: the first session is cancelled (one at a time app-wide).
    let mut other = sage_speech::DictationModel::new();
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    assert!(other.start(&r.service, "b", Arc::new(move |id, ev| { let _ = tx.lock().unwrap().send((id, ev)); })));
    r.pump_until("first off", |r| r.model.phase == VoicePhase::Off);
    assert!(r.actions.is_empty(), "cancelled session: no text, no toast: {:?}", r.actions);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (id, ev) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())).expect("second session events");
        other.handle(id, ev);
        if other.recording_start.is_some() {
            break;
        }
    }
    other.cancel();
    r.wait_session_end();
}

#[test]
fn level_and_live_updates_are_cheap_on_main() {
    // Perf budget: level/live-text updates ≤ 2 ms main at ≤ 30 Hz.
    let mut m = sage_speech::DictationModel::new();
    let rec = FakeRecognizer::new(true);
    let mut r = Rig::new("perf", rec, RigOptions::default());
    m.start(&r.service, "", r.deliver.clone());
    let id = m.session();
    let t0 = Instant::now();
    for i in 0..3000 {
        m.handle(id, VoiceEvent::Level([0.1, 0.2, 0.3, 0.4, 0.5, 0.6, (i % 10) as f32 / 10.0]));
        m.handle(id, VoiceEvent::LiveText(format!("слово {i} и ещё немного текста для проверки")));
    }
    let per = t0.elapsed() / 6000;
    eprintln!("main-thread cost per update: {per:?}");
    assert!(per < Duration::from_micros(50), "{per:?}");
    m.cancel();
    r.settle(Duration::from_millis(20));
    r.wait_session_end();
}

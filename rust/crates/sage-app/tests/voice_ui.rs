//! Offscreen checks of `sage_app::ui::voice` (main thread, `harness = false`; no microphone, no
//! prompt, no visible window): snapshots of every overlay state (dark/light),
//! controller flow in an offscreen TestWindow with a fake recognizer (mic → overlay → live text →
//! Return → Send; Esc → restore), CA-loop check (rings/breathing never re-render), main-thread cost
//! of level/live updates. PNGs go to `$VOICE_UI_OUT` (default: the system temp dir); the SwiftUI
//! comparison runs in the SageVoice lab (see PORTING_NOTES).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use sage_design::prelude::*;
use sage_speech::testing::{FakeHandle, FakeRecognizer, fast_timing, install_giga, tone, update};
use sage_speech::{FixedMicPermission, FixtureSource, SpeechBackends, SpeechPrefs, SpeechService, VoiceAction, VoicePhase};
use sage_app::ui::voice::{self, OverlayState, VoiceController};

fn out_dir() -> PathBuf {
    let d = PathBuf::from(std::env::var("VOICE_UI_OUT").unwrap_or_else(|_| std::env::temp_dir().join("sage-voice-ui").to_string_lossy().into_owned()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn snapshots() {
    let dir = out_dir();
    let base = Instant::now();
    let cases: Vec<(&str, OverlayState)> = vec![
        ("permission", OverlayState { phase: VoicePhase::Permission, levels: [0.12; 7], recording_start: None, live_text: String::new() }),
        (
            "listening",
            OverlayState {
                phase: VoicePhase::Listening,
                levels: [0.12, 0.3, 0.55, 0.8, 0.45, 0.25, 0.6],
                recording_start: None, // «0:00» like the SwiftUI reference
                live_text: String::new(),
            },
        ),
        (
            "listening_live",
            OverlayState {
                phase: VoicePhase::Listening,
                levels: [0.2, 0.4, 0.7, 0.9, 0.5, 0.3, 0.2],
                recording_start: Some(base - Duration::from_secs(75)),
                live_text: "Привет, создай, пожалуйста, новую заметку про планы на выходные и добавь туда список покупок, \
                            который мы обсуждали вчера вечером"
                    .into(),
            },
        ),
        ("transcribing", OverlayState { phase: VoicePhase::Transcribing, levels: [0.12; 7], recording_start: None, live_text: String::new() }),
        (
            "transcribing_live",
            OverlayState {
                phase: VoicePhase::Transcribing,
                levels: [0.12; 7],
                recording_start: None,
                live_text: "Привет, создай, пожалуйста, новую заметку".into(),
            },
        ),
    ];
    for dark in [true, false] {
        let p = if dark { ThemePalette::dark(AccentPreset::GREEN) } else { ThemePalette::light(AccentPreset::GREEN) };
        for (name, s) in &cases {
            let view = with_palette(p, || {
                voice::voice_overlay_body(&p, s, false, base, Rc::new(|| {}), Rc::new(|| {}))
                    .frame(FrameSpec::fixed(420.0, 640.0))
                    .background(p.bg)
            });
            let opts = SnapshotOptions {
                proposal: Some(Size { width: 420.0, height: 640.0 }),
                scale: 2.0,
                color_scheme: if dark { ColorScheme::Dark } else { ColorScheme::Light },
                ..SnapshotOptions::default()
            };
            let img = snapshot(view, &opts).expect("snapshot");
            assert_eq!((img.width, img.height), (840, 1280));
            let path = dir.join(format!("voice_{name}_{}.png", if dark { "dark" } else { "light" }));
            img.write_png(&path).unwrap();
        }
        let mic = with_palette(p, || {
            HStack::new(views![voice::mic_button_body(&p, false, Rc::new(|| {})), voice::mic_button_body(&p, true, Rc::new(|| {}))])
                .spacing(8.0)
                .padding(8.0)
                .background(p.bg)
        });
        let img = snapshot(mic, &SnapshotOptions { color_scheme: if dark { ColorScheme::Dark } else { ColorScheme::Light }, ..SnapshotOptions::default() })
            .unwrap();
        img.write_png(&dir.join(format!("voice_mic_{}.png", if dark { "dark" } else { "light" }))).unwrap();
    }
    eprintln!("snapshots → {}", dir.display());
}

struct Flow {
    _root: tempfile::TempDir,
    suite_name: String,
    defaults: Arc<kit_platform::prefs::Defaults>,
    rec: Arc<FakeRecognizer>,
    voice: VoiceController,
    actions: Rc<RefCell<Vec<VoiceAction>>>,
    input: Rc<RefCell<String>>,
}

impl Drop for Flow {
    fn drop(&mut self) {
        sage_core::test_support::clear_suite(&self.suite_name, &self.defaults);
    }
}

fn flow(tag: &str, rec: FakeRecognizer) -> Flow {
    flow_paced(tag, rec, Duration::from_millis(1))
}

/// `pace` per 320-sample block (20 ms = real time).
fn flow_paced(tag: &str, rec: FakeRecognizer, pace: Duration) -> Flow {
    let root = tempfile::tempdir().unwrap();
    install_giga(root.path()).unwrap();
    let suite_name = format!("dev.kslive.sage.tests.voice-ui-{tag}");
    let defaults = Arc::new(kit_platform::prefs::Defaults::suite(&suite_name).unwrap());
    sage_core::settings::SettingsOn::new(&defaults).set_speech_model(sage_speech::catalog::KitCatalog::GIGAAM_ID);
    let rec = Arc::new(rec);
    let svc = SpeechService::with_backends(
        sage_speech::asr_config(root.path(), true),
        SpeechPrefs::Suite(defaults.clone()),
        SpeechBackends {
            recognizer: Some(Arc::new(FakeHandle(rec.clone()))),
            audio: {
                // Mic-like cadence: 320 samples (20 ms) per callback.
                let samples = tone(4.0, 0.2);
                Arc::new(move || {
                    Box::new(FixtureSource::new(samples.clone(), 320, Some(pace))) as Box<dyn sage_speech::AudioSource>
                })
            },
            permission: Arc::new(FixedMicPermission { authorized: true, grant: true }),
            timing: fast_timing(),
        },
    );
    let actions: Rc<RefCell<Vec<VoiceAction>>> = Rc::default();
    let input = Rc::new(RefCell::new(String::from("заметка")));
    let voice = VoiceController::new(svc, {
        let (actions, input) = (actions.clone(), input.clone());
        Rc::new(move |a: VoiceAction| {
            match &a {
                VoiceAction::SetInput(t) => *input.borrow_mut() = t.clone(),
                VoiceAction::Send(_) => input.borrow_mut().clear(),
                VoiceAction::Toast { .. } => {}
            }
            actions.borrow_mut().push(a);
        })
    });
    Flow { _root: root, suite_name, defaults, rec, voice, actions, input }
}

fn chat_root(f: &Flow) -> impl Fn() -> View + 'static {
    let (voice, input) = (f.voice.clone(), f.input.clone());
    move || {
        let p = palette();
        let composer = (!voice.shows_overlay()).then(|| {
            let text = input.borrow().clone();
            let input = input.clone();
            HStack::new(views![
                Text::new(text).foreground(p.tx),
                Spacer::new(),
                voice::mic_button(&voice, move || input.borrow().clone()).id("mic"),
            ])
            .padding(12.0)
            .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::BOTTOM))
        });
        ZStack::new(views![
            Rectangle::new().fill(p.bg),
            composer.map(|c| c.into_view()).unwrap_or_else(|| EmptyView::new().into_view()),
            voice::voice_overlay(&voice),
        ])
        .into_view()
    }
}

fn pump_until(w: &TestWindow, what: &str, cond: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        w.pump(0.01);
    }
}

fn confirm_flow() {
    let rec = FakeRecognizer::new(false);
    let mut rec = rec;
    rec.live_decode = "привет мир".into();
    *rec.final_result.lock().unwrap() = Ok("привет мир".into());
    let f = flow("confirm", rec);
    assert!(f.voice.available(), "mic visible");
    let host = Host::new(chat_root(&f));
    let w = TestWindow::new(&host, Size { width: 420.0, height: 640.0 });
    w.pump(0.05);
    // Mic sits at the bottom-right of the composer.
    w.click(Point { x: 420.0 - 12.0 - 17.0, y: 640.0 - 12.0 - 17.0 });
    pump_until(&w, "overlay", || f.voice.shows_overlay());
    pump_until(&w, "live text in overlay", || f.voice.phase() == VoicePhase::Listening && w.click_text("привет мир"));
    // Return = ✓ (keyboard_shortcut_default).
    assert!(w.key(Key::Return, Modifiers::NONE), "Return handled by the overlay");
    pump_until(&w, "sent", || f.actions.borrow().iter().any(|a| matches!(a, VoiceAction::Send(_))));
    assert_eq!(*f.actions.borrow(), vec![VoiceAction::Send("заметка привет мир".into())]);
    pump_until(&w, "overlay gone", || !f.voice.shows_overlay());
    eprintln!("confirm flow ok: {:?}", f.rec.calls());
}

fn cancel_flow() {
    let f = flow("cancel", FakeRecognizer::new(false));
    let host = Host::new(chat_root(&f));
    let w = TestWindow::new(&host, Size { width: 420.0, height: 640.0 });
    w.pump(0.05);
    f.voice.toggle("заметка");
    pump_until(&w, "listening", || f.voice.phase() == VoicePhase::Listening);
    w.pump(0.1);
    assert!(w.key(Key::Escape, Modifiers::NONE), "Esc handled by the overlay");
    pump_until(&w, "restored", || !f.actions.borrow().is_empty());
    assert_eq!(*f.actions.borrow(), vec![VoiceAction::SetInput("заметка".into())]);
    assert!(!f.voice.shows_overlay());
    w.pump(0.2);
    assert!(!f.rec.calls().iter().any(|c| c.starts_with("decode-final")), "no final pass on cancel");
}

fn loops_and_perf() {
    let mut rec = FakeRecognizer::new(true);
    *rec.live.lock().unwrap() = (0..200).map(|i| update(&[], Some(&format!("слово {i}")))).collect();
    rec.streams = true;
    let f = flow_paced("perf", rec, Duration::from_millis(20));
    let host = Host::new(chat_root(&f));
    let w = TestWindow::new(&host, Size { width: 420.0, height: 640.0 });
    w.pump(0.05);
    f.voice.toggle("");
    pump_until(&w, "listening", || f.voice.phase() == VoicePhase::Listening);
    w.pump(0.3);
    // Rings + breathing are infinite CA animations: `animated_layers` skips those, so a steady
    // overlay must show no finite (update-driven) animation other than level bars.
    kit_ui::host::record_render_stats(true);
    let _ = kit_ui::host::take_render_stats();
    let t0 = Instant::now();
    w.pump(1.0);
    let stats = kit_ui::host::take_render_stats();
    let secs = t0.elapsed().as_secs_f64();
    let mut totals: Vec<f64> = stats.iter().map(|s| s.total.as_secs_f64() * 1000.0).collect();
    totals.sort_by(f64::total_cmp);
    let p50 = totals.get(totals.len() / 2).copied().unwrap_or(0.0);
    let p95 = totals.get(totals.len() * 95 / 100).copied().unwrap_or(0.0);
    let max = totals.last().copied().unwrap_or(0.0);
    let hz = stats.len() as f64 / secs;
    assert!(stats.len() >= 15, "levels drive renders while listening ({})", stats.len());
    eprintln!("listening: {} renders in {secs:.2}s ({hz:.1} Hz), render ms p50 {p50:.2} p95 {p95:.2} max {max:.2}", stats.len());
    assert!(hz <= 31.0, "≤ 30 Hz main-thread updates ({hz:.1})");
    // Budget is for optimized builds; debug builds get headroom.
    let budget = if cfg!(debug_assertions) { 6.0 } else { 2.0 };
    assert!(p95 <= budget, "level/live update ≤ {budget} ms main (p95 {p95:.2} ms)");
    // Rings + breathing are CA loops (render server): once the audio ends no event arrives and the
    // overlay must not re-render although its loops keep running.
    w.pump(4.5);
    let _ = kit_ui::host::take_render_stats();
    w.pump(1.0);
    let idle = kit_ui::host::take_render_stats().len();
    eprintln!("idle overlay renders in 1 s: {idle}");
    assert!(idle <= 1, "rings/breathing never re-render the overlay ({idle} renders)");
    assert!(kit_ui::testing::animated_layers(&host.ns_view()).is_empty(), "no finite animations while idle");
    f.voice.cancel();
    w.pump(0.1);
}


fn main() {
    sage_core::test_support::install_identity();
    SageFonts::register().expect("fonts");
    set_palette(ThemePalette::dark(AccentPreset::GREEN));
    snapshots();
    confirm_flow();
    cancel_flow();
    loops_and_perf();
    eprintln!("voice_ui: all checks passed");
}

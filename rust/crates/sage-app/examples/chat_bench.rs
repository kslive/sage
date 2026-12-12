//! Chat transcript bench (specs/06 §12, W11): offscreen `TestWindow` (never shown, never key), the real
//! `transcript_view` + `MessageList`. `cargo run --release -p sage-app --example chat_bench`.
//!
//! * stream: a ≈ 2k-token answer (table + 3 code blocks + list) delivered in 30 Hz batches — main-thread
//!   ms per update (upsert + render) and the tokens/s the pipeline renders back to back;
//! * open: a 1000-message chat with code and tables, opened like a chat switch (`replace_all` on the
//!   transcript that showed the streamed answer) — first render ms, rows materialized;
//! * scroll: wheel events through that chat frame by frame — main ms per frame, worst frame;
//! * fold: trace fold at turn end / expand / collapse — the model call plus the animated render the
//!   run loop does for it; highlight: 200-line block on the worker (main ms, ms to appear);
//! * idle: renders per second with nothing streaming.
//!
//! Prints `sage_bench` TSV (`metric value unit budget status`), exits 1 when a budget is exceeded.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use sage_ai::{AiEngine, EngineRef, Message, Part, StepDetail, StepStatus};
use sage_app::ui::chat::code;
use sage_app::ui::chat::transcript::{MessageList, TranscriptConfig, set_clipboard_sink, transcript_view};
use sage_app::ui::chat::trace::UiToggle;
use sage_bench::{Report, percentile, time_ms};
use sage_core::localization::{AppLanguage, set_language};
use sage_design::prelude::*;

#[path = "../tests/support/chat_fixture.rs"]
mod chat_fixture;
use chat_fixture::{SHORT_ANSWER, long_answer, tokens};

const SIZE: Size = Size { width: 900.0, height: 720.0 };

fn render_total_ms() -> f64 {
    kit_ui::host::take_render_stats().iter().map(|s| s.total.as_secs_f64() * 1000.0).sum()
}

/// Main-thread ms of a change made the way the app makes it — the model call (which invalidates,
/// inside `with_animation` when the change animates) plus the render the run loop then does for
/// it — and whether that render was animated.
fn change_ms(w: &TestWindow, f: impl FnOnce()) -> (f64, bool) {
    let _ = kit_ui::host::take_render_stats();
    let (_, model_ms) = time_ms(f);
    let t0 = Instant::now();
    loop {
        w.pump(0.001);
        if let Some(s) = kit_ui::host::take_render_stats().first() {
            return (model_ms + s.total.as_secs_f64() * 1000.0, s.animated);
        }
        assert!(t0.elapsed() < Duration::from_secs(2), "the change rendered");
    }
}

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos: u32, relative_priority: i32) -> i32;
}

fn main() {
    // Same foreground main-thread QoS as the palette and Settings interaction benches.
    // SAFETY: this changes only the calling thread, before the window is created.
    unsafe { pthread_set_qos_class_self_np(0x21, 0) };
    sage_core::test_support::install_identity();
    SageFonts::register().expect("fonts");
    set_language(AppLanguage::Ru);
    set_palette(ThemePalette::dark(AccentPreset::GREEN));
    set_clipboard_sink(Some(Rc::new(|_| {})));
    let mut r = Report::new("chat_bench");

    let list = Rc::new(RefCell::new(MessageList::default()));
    let cfg = TranscriptConfig { engine_label: "GLM · glm-4.6".into(), ..TranscriptConfig::default() };
    let (l2, c2) = (list.clone(), cfg.clone());
    let host = Host::new(move || transcript_view(l2.clone(), c2.clone()));
    let w = TestWindow::new(&host, SIZE);
    // TestWindow pumps NSRunLoop without NSApplication.run. Initialize the
    // app event queue as a normal launch does, before starting the workload.
    // Peek only. No scroll or other event is sent, removed or consumed.
    let (_, queue_ms) = time_ms(|| {
        let app = objc2_app_kit::NSApplication::sharedApplication(objc2::MainThreadMarker::new().unwrap());
        app.nextEventMatchingMask_untilDate_inMode_dequeue(
            objc2_app_kit::NSEventMask::ScrollWheel,
            Some(&objc2_foundation::NSDate::distantPast()),
            // SAFETY: immutable Foundation constant.
            unsafe { objc2_foundation::NSDefaultRunLoopMode },
            false,
        )
    });
    r.metric("appkit_event_queue_setup_ms", queue_ms, "ms", None);
    w.pump(0.2);
    kit_ui::host::record_render_stats(true);

    // ------------------------------------------------------------------------------- streaming
    let md = long_answer();
    let toks = tokens(&md);
    let mut msg = Message::assistant();
    msg.engine = Some(EngineRef { engine: AiEngine::Glm, model: "glm-4.6".into(), display: "GLM · glm-4.6".into() });
    // A trace before the answer, like a real turn.
    msg.parts.push(Part::Step {
        call_id: "c1".into(),
        tool: "list".into(),
        chip: sage_tools::Chip { kind: sage_tools::ChipKind::Folder, icon: "📂".into(), text: "Смотрю Work/W/Meetings…".into(), summary: Some("4 заметки, 2 папки".into()), target: Some("Work/W/Meetings".into()), hidden: false },
        status: StepStatus::Done,
        summary: Some("4 заметки, 2 папки".into()),
        detail: Some(StepDetail { args: serde_json::json!({"path": "Work/W/Meetings"}), result: None, error: None, cached: false, prerun: false }),
    });
    let id = msg.id;
    list.borrow_mut().upsert(Message::user("Сравни подходы и покажи код", vec![]), None);
    list.borrow_mut().upsert(msg.clone(), None);
    list.borrow_mut().set_running(Some(id));
    host.render_now();
    w.pump(0.1);
    let _ = render_total_ms();
    let mut text = String::new();
    let mut per_update: Vec<f64> = Vec::new();
    let detail = std::env::var_os("SAGE_BENCH_DETAIL").is_some();
    let batch = 8; // 30 Hz × 8 tokens ≈ 240 tok/s, faster than any engine Sage runs
    for chunk in toks.chunks(batch) {
        for t in chunk {
            text.push_str(t);
        }
        let mut m = msg.clone();
        m.text = text.clone();
        m.parts.push(Part::Text { markdown: text.clone() });
        let (_, upsert_ms) = time_ms(|| list.borrow_mut().upsert(m, None));
        let (_, render_ms) = time_ms(|| host.render_now());
        let stats = kit_ui::host::take_render_stats();
        if detail && upsert_ms + render_ms >= 3.0 {
            eprintln!("stream {} bytes {} upsert {upsert_ms:.3} render {render_ms:.3} {stats:?}", per_update.len(), text.len());
        }
        per_update.push(upsert_ms + render_ms);
    }
    let total_main: f64 = per_update.iter().sum();
    r.metric("stream_tokens", toks.len() as f64, "tokens", None);
    r.metric("stream_update_main_ms_p50", percentile(&per_update, 50.0), "ms", None);
    r.metric("stream_update_main_ms_p95", percentile(&per_update, 95.0), "ms", Some(4.0));
    r.metric("stream_update_main_ms_max", percentile(&per_update, 100.0), "ms", Some(8.0));
    r.metric("stream_tokens_per_s_rendered", toks.len() as f64 / (total_main / 1000.0), "tok/s", None);
    r.metric("stream_update_rate", 30.0, "Hz", Some(30.0));
    let mut fin = msg.clone();
    fin.text = text.clone();
    fin.parts.push(Part::Text { markdown: text.clone() });
    fin.stats = Some(sage_ai::TurnStats { total_ms: 8400, ..Default::default() });
    list.borrow_mut().upsert(fin, None);

    // Trace fold at turn end + expand/collapse (animated, `SageMotion.smooth`).
    let (fold_end, animated) = change_ms(&w, || list.borrow_mut().set_running(None));
    w.pump(0.4);
    let (expand, _) = change_ms(&w, || list.borrow_mut().toggle(id, UiToggle::Trace));
    w.pump(0.4);
    let (collapse, _) = change_ms(&w, || list.borrow_mut().toggle(id, UiToggle::Trace));
    w.pump(0.4);
    r.metric("trace_fold_at_end_main_ms", fold_end, "ms", Some(8.0));
    r.metric("trace_fold_animated", animated as u8 as f64, "bool", None);
    r.metric("trace_expand_main_ms", expand, "ms", Some(8.0));
    r.metric("trace_collapse_main_ms", collapse, "ms", Some(8.0));

    // ---------------------------------------------------------------------------- highlighting
    let code_200: String = (0..200).map(|i| format!("    let v{i} = compute({i}, \"s{i}\"); // note {i}\n")).collect();
    let _ = code::highlighted("rust", "fn warm() {}", None);
    let t0 = Instant::now();
    while code::cache_len() == 0 && t0.elapsed() < Duration::from_secs(5) {
        w.pump(0.005);
    }
    let before = code::cache_len();
    let (_, main_ms) = time_ms(|| code::highlighted("rust", &code_200, None));
    let t0 = Instant::now();
    while code::cache_len() == before && t0.elapsed() < Duration::from_secs(5) {
        w.pump(0.002);
    }
    r.metric("highlight_200_lines_main_ms", main_ms, "ms", Some(0.5));
    r.metric("highlight_200_lines_to_appear_ms", t0.elapsed().as_secs_f64() * 1000.0, "ms", Some(50.0));

    // -------------------------------------------------------------------------- 1000 messages
    let mut msgs = Vec::with_capacity(1000);
    for i in 0..500 {
        msgs.push(Message::user(format!("Вопрос {i}: что в заметках про бюджет?"), vec![]));
        let mut a = Message::assistant();
        a.text = SHORT_ANSWER.into();
        a.parts = vec![Part::Text { markdown: SHORT_ANSWER.into() }];
        a.engine = Some(EngineRef { engine: AiEngine::DeepSeek, model: "deepseek-flash".into(), display: "DeepSeek · deepseek-flash".into() });
        msgs.push(a);
    }
    let _ = render_total_ms();
    let (_, open_ms) = time_ms(|| {
        list.borrow_mut().replace_all(msgs);
        host.render_now();
    });
    w.pump(0.3);
    let built = list.borrow().built_rows();
    r.metric("open_1000_first_render_ms", open_ms, "ms", Some(100.0));
    r.metric("open_1000_messages_materialized", built as f64, "rows", Some(30.0));

    // Scroll up through the chat, one wheel step per 120 Hz frame.
    let _ = render_total_ms();
    let mid = Point::new(SIZE.width / 2.0, SIZE.height / 2.0);
    let mut frames: Vec<f64> = Vec::new();
    let mut phases: [Vec<f64>; 5] = Default::default();
    let start = list.borrow().scroll_geometry().map_or(0.0, |g| g.offset.y);
    // macOS delivers a ready NSEvent. Record the test-only construction
    // separately. The very first delivery, hit test and draw are still timed.
    let (ok, setup) = time_ms(|| w.driver().prepare_scroll(mid, 0.0, -60.0));
    assert!(ok);
    assert_eq!(list.borrow().scroll_geometry().map_or(0.0, |g| g.offset.y), start);
    r.metric("scroll_1000_input_setup_ms", setup, "ms", None);
    for _ in 0..600 {
        let (_, ms) = time_ms(|| {
            assert!(w.driver().scroll(mid, 0.0, -60.0), "wheel reached the transcript");
            host.render_now();
        });
        frames.push(ms);
        let samples = kit_ui::host::take_render_stats();
        let mut totals = [0.0; 5];
        totals[0] = ms;
        for s in samples {
            totals[0] -= s.total.as_secs_f64() * 1000.0;
            for (bucket, time) in totals.iter_mut().skip(1).zip([s.build, s.layout, s.reconcile, s.commit]) {
                *bucket += time.as_secs_f64() * 1000.0;
            }
        }
        if detail && ms >= 3.0 {
            eprintln!("wheel {} total {ms:.3} input {:.3} build {:.3} layout {:.3} reconcile {:.3} commit {:.3}",
                frames.len(), totals[0], totals[1], totals[2], totals[3], totals[4]);
        }
        for (v, value) in phases.iter_mut().zip(totals) {
            v.push(value);
        }
    }
    w.pump(0.05);
    let end = list.borrow().scroll_geometry().map_or(0.0, |g| g.offset.y);
    r.metric("scroll_1000_frame_main_ms_p50", percentile(&frames, 50.0), "ms", None);
    r.metric("scroll_1000_frame_main_ms_p95", percentile(&frames, 95.0), "ms", Some(4.0));
    r.metric("scroll_1000_frame_main_ms_max", percentile(&frames, 100.0), "ms", Some(16.0));
    for (name, samples) in ["wheel", "build", "layout", "reconcile", "commit"].into_iter().zip(&phases) {
        r.metric(&format!("scroll_1000_{name}_ms_p95"), percentile(samples, 95.0), "ms", None);
    }
    r.metric("scroll_rows_materialized_total", list.borrow().built_rows() as f64, "rows", None);
    // 600 × 60 pt of wheel (plus anchoring as estimated rows above get measured): the transcript
    // really moved, also over code blocks and tables.
    r.metric("scroll_distance_pt", start - end, "pt", None);
    assert!(start - end > 30_000.0, "the transcript must traverse the 600 wheel samples");

    // --------------------------------------------------------------------------------- idle
    w.pump(0.5);
    let _ = kit_ui::host::take_render_stats();
    w.pump(1.0);
    let idle = kit_ui::host::take_render_stats().len();
    r.metric("idle_renders_per_s", idle as f64, "renders", Some(1.0));
    kit_ui::host::record_render_stats(false);
    set_clipboard_sink(None);
    r.finish()
}

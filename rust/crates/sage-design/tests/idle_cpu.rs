//! Repeat-forever loops cost no main-thread CPU (WORK.md W13 acceptance): each loop component is
//! mounted in an offscreen window, settles, and then the main run loop idles for a few seconds while
//! the main thread's CPU time (`thread_info(THREAD_BASIC_INFO)`) is sampled. The loops must be Core
//! Animation animations installed once (render server), so the main thread stays asleep: the delta has
//! to match an empty window's. Also asserts each loop really installed an infinite CA animation, and
//! that the model state of `typing_dots` (what a model-state snapshot / `ImageRenderer` shows) is
//! 1.1.0's phase 0.
//!
//! `cargo test -p sage-design --test idle_cpu` (harness = false: AppKit needs the main thread).

use kit_ui::prelude::*;
use kit_ui::testing::{TestWindow, layer_tree};
use objc2_quartz_core::CAMediaTiming;
use sage_design::prelude::*;

/// Seconds of idle sampling per component.
const IDLE: f64 = 3.0;
/// Main-thread budget while idle: run-loop wake-ups of an empty window cost a few µs; a per-frame
/// driver at 60 Hz would cost milliseconds.
const BUDGET_MS: f64 = 1.5;

/// CPU time (user + system, µs) the calling thread used so far.
fn thread_cpu_us() -> u64 {
    unsafe extern "C" {
        fn mach_thread_self() -> u32;
        fn mach_port_deallocate(task: u32, name: u32) -> i32;
        fn thread_info(thread: u32, flavor: i32, info: *mut i32, count: *mut u32) -> i32;
        static mach_task_self_: u32;
    }
    const THREAD_BASIC_INFO: i32 = 3;
    // `thread_basic_info`: user_time {s, µs}, system_time {s, µs}, cpu_usage, policy, run_state,
    // flags, suspend_count, sleep_time.
    let mut info = [0i32; 10];
    let mut count = info.len() as u32;
    // SAFETY: `info` holds THREAD_BASIC_INFO_COUNT integers; the port names this live thread and its
    // extra send right is released right after.
    let ok = unsafe {
        let port = mach_thread_self();
        let r = thread_info(port, THREAD_BASIC_INFO, info.as_mut_ptr(), &mut count);
        mach_port_deallocate(mach_task_self_, port);
        r == 0
    };
    assert!(ok, "thread_info failed");
    let us = |s: i32, u: i32| s as u64 * 1_000_000 + u as u64;
    us(info[0], info[1]) + us(info[2], info[3])
}

/// Infinite CA animations attached anywhere under the window's content view.
fn infinite_animations(win: &TestWindow) -> usize {
    layer_tree(&win.host().ns_view())
        .iter()
        .map(|l| {
            l.animationKeys().map_or(0, |keys| {
                keys.iter()
                    // SAFETY: plain getter with a key the layer just reported.
                    .filter(|k| unsafe { l.animationForKey(k) }.is_some_and(|a| a.repeatCount().is_infinite() || a.repeatDuration().is_infinite()))
                    .count()
            })
        })
        .sum()
}

struct Sample {
    name: &'static str,
    cpu_ms: f64,
    loops: usize,
    renders: usize,
}

fn measure(name: &'static str, size: Size, build: fn() -> View) -> Sample {
    let host = Host::new(move || {
        set_palette(ThemePalette::dark(AccentPreset::GREEN));
        build()
    });
    let win = TestWindow::new(&host, size);
    // Settle: on_appear starts the loops, first renders and commits happen.
    win.pump(1.0);
    // Measure both processes of interest separately. AppKit can wake the
    // run loop even when the host never builds a new frame.
    kit_ui::host::record_render_stats(true);
    let before = thread_cpu_us();
    win.pump(IDLE);
    let cpu_ms = (thread_cpu_us() - before) as f64 / 1000.0;
    let renders = kit_ui::host::take_render_stats().len();
    kit_ui::host::record_render_stats(false);
    Sample { name, cpu_ms, loops: infinite_animations(&win), renders }
}

/// (label, window size, view, must be a CA loop).
type LoopCase = (&'static str, Size, fn() -> View, bool);

fn main() {
    let _ = SageFonts::register();
    let cases: [LoopCase; 8] = [
        ("empty window", Size::new(200.0, 100.0), || Color::CLEAR.into_view(), false),
        ("GlowRing", Size::new(80.0, 80.0), || glow_ring(15.0, 9.0, None), true),
        ("shimmer (skeleton)", Size::new(240.0, 40.0), || skeleton_bar(Some(200.0), 12.0, true), true),
        ("spinner", Size::new(60.0, 60.0), || sage_spinner(20.0, None), true),
        ("AIGlowBorder", Size::new(320.0, 120.0), || ai_glow_border(Color::CLEAR.frame(FrameSpec::fixed(280.0, 80.0)), true, 12.0), true),
        ("AskSagePill border", Size::new(260.0, 60.0), || ask_sage_pill("Спросить Sage", Some("⌘J"), || {}), true),
        ("OnboardingBackground", Size::new(520.0, 340.0), onboarding_background, true),
        ("TypingDots", Size::new(80.0, 40.0), || typing_dots(None), true),
    ];
    let mut samples = Vec::new();
    for (name, size, build, ca_loop) in cases {
        let s = measure(name, size, build);
        eprintln!(
            "{:<34} main thread {:>7.3} ms / {IDLE} s = {:.3} %   infinite CA animations: {}   renders: {}",
            s.name,
            s.cpu_ms,
            s.cpu_ms / (IDLE * 1000.0) * 100.0,
            s.loops,
            s.renders
        );
        samples.push((s, ca_loop));
    }
    let mut fails = Vec::new();
    for (s, ca_loop) in &samples {
        if *ca_loop && s.loops == 0 {
            fails.push(format!("{}: no repeat-forever Core Animation animation installed", s.name));
        }
        if *ca_loop && s.renders != 0 {
            fails.push(format!("{}: {} unexpected host renders during idle", s.name, s.renders));
        }
        if *ca_loop && s.cpu_ms > BUDGET_MS {
            fails.push(format!("{}: {:.3} ms main-thread CPU in {IDLE} s idle (budget {BUDGET_MS} ms)", s.name, s.cpu_ms));
        }
    }
    // Model state (animations stripped, on_appear run) = Swift TypingDots phase 0.
    let snap = |v: View| {
        set_palette(ThemePalette::dark(AccentPreset::GREEN));
        kit_ui::snapshot::snapshot(v, &kit_ui::snapshot::SnapshotOptions::default()).expect("snapshot")
    };
    let live = snap(typing_dots(None));
    let phase0 = snap(typing_dots_body(ThemePalette::dark(AccentPreset::GREEN).tx3, 0));
    if (live.width, live.height) != (phase0.width, phase0.height) || live.data != phase0.data {
        fails.push("TypingDots: model-state snapshot differs from phase 0 (dot 0 lit, dots 1–2 at rest)".into());
    } else {
        eprintln!("TypingDots model state = phase 0 (pixel-identical)");
    }
    if !fails.is_empty() {
        eprintln!("FAIL:\n  {}", fails.join("\n  "));
        std::process::exit(1);
    }
    eprintln!("idle_cpu: ok ({} loops)", samples.iter().filter(|(_, l)| *l).count());
}

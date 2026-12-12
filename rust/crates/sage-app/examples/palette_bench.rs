//! Search palette bench (W04 UI): main-thread cost of a keystroke in the ⌘F palette and of the
//! results landing, on an APFS clone of the 1494-note structural replica. The palette overlay runs in
//! an offscreen, never-shown `TestWindow` (never key for the window server, app never activated);
//! keys are typed into the focused field with `kit_ui::testing::events`; every host render is timed
//! by phase (`kit_ui::host::RenderStats`).
//!
//! Per keystroke: `keystroke` = the field change (binding → model → debounce timer) + the render it
//! causes (initial skeleton or preserved results); `results` = the render(s) after the worker's rows are applied on main;
//! `keystroke_to_results` = both (budget 4 ms, p95). Each prefix waits for its results, i.e. the
//! worst case where every keystroke produces a result update.
//!
//! `CARGO_TARGET_DIR=… cargo run --release -p sage-app --example palette_bench`
//! (`SAGE_BENCH_VAULT=<dir>` to use another vault; it is cloned, never modified).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use kit_ui::host::{record_render_stats, take_render_stats};
use kit_ui::prelude::*;
use kit_ui::testing::{TestWindow, pump};
use objc2::MainThreadMarker;
use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
use sage_app::ui::search::{DEBOUNCE, PaletteActions, SearchPalette, search_overlay};
use sage_bench::{Report, percentile, time_ms};
use sage_core::localization::{AppLanguage, set_language};
use sage_design::prelude::SageFonts;
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, Vault};

const SUITE: &str = "dev.kslive.kit.tests.sage-palette-bench";
const SIZE: Size = Size { width: 1180.0, height: 760.0 };
const BUDGET_MS: f64 = 4.0;
/// Typed char by char; ru + en, titles, body words, dates, fuzzy, typos, no-hit.
const QUERIES: &[&str] = &[
    "безопасность", "pilot", "gateway", "harbor", "календарь", "meetings", "26.06.2026", "2026-06", "вчера", "за май",
    "качество", "kickoff", "pgw", "фаза", "запуск", "безопастность", "notes", "zzqxj", "work", "план",
];

unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos: u32, relative_priority: i32) -> i32;
}
/// `QOS_CLASS_USER_INTERACTIVE` — the QoS of a foreground app's main thread (P-cores).
const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;

fn replica() -> PathBuf {
    std::env::var_os("SAGE_BENCH_VAULT").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/structural-replica")
    })
}

/// APFS clone (`cp -c`) into the temp dir: the bench never touches the source tree.
fn clone_vault(src: &Path) -> PathBuf {
    let dst = std::env::temp_dir().join(format!("sage-palette-bench-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dst);
    let ok = std::process::Command::new("/bin/cp").arg("-cR").arg(src).arg(&dst).status().expect("cp").success();
    assert!(ok, "cp -cR {} {}", src.display(), dst.display());
    dst
}

/// Renders since the last call: (total ms, count, [build, layout, reconcile, commit] ms).
fn renders() -> (f64, usize, [f64; 4]) {
    let stats = take_render_stats();
    let ms = |f: fn(&kit_ui::host::RenderStats) -> Duration| stats.iter().map(|s| f(s).as_secs_f64() * 1000.0).sum::<f64>();
    (ms(|s| s.total), stats.len(), [ms(|s| s.build), ms(|s| s.layout), ms(|s| s.reconcile), ms(|s| s.commit)])
}

fn main() {
    let _mtm = MainThreadMarker::new().expect("main thread");
    // SAFETY: plain libc call on the current thread.
    unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) };
    // Keep an offscreen, never-key test process at interactive latency during the debounce
    // pauses, as in live QA. The activity does not prevent display or system sleep.
    let process = NSProcessInfo::processInfo();
    let activity = process.beginActivityWithOptions_reason(
        NSActivityOptions::UserInitiatedAllowingIdleSystemSleep | NSActivityOptions::LatencyCritical,
        &NSString::from_str("Sage palette interaction measurements"),
    );
    kit_platform::identity::install_for_tests();
    // SAFETY: single-threaded here (no worker started yet).
    unsafe { std::env::set_var("KIT_DEFAULTS_SUITE", SUITE) };
    set_language(AppLanguage::Ru);
    let _ = SageFonts::register();

    let root = clone_vault(&replica());
    let vault = Vault::open(&root).expect("open vault");
    assert!(vault.wait_ready(Duration::from_secs(30)));
    let (index, build_ms) = time_ms(|| SearchIndex::build_blocking(&vault));
    let notes = index.len();

    let noop = PaletteActions { open_note: Rc::new(|_: RelPath| {}), reveal: Rc::new(|_: RelPath| {}), ask: Rc::new(|_: String| {}) };
    let palette = SearchPalette::new(index.clone(), vault.clone(), State::new(false), noop);
    let pal = palette.clone();
    let host = Host::new(move || ZStack::new(views![Color::hex("#08090A"), search_overlay(&pal)]).into_view());
    let w = TestWindow::new(&host, SIZE);
    w.set_key_for_test(true);

    // Include any follow-up render caused by appear callbacks in the opening cost.
    record_render_stats(true);
    let detail = std::env::var_os("SAGE_BENCH_DETAIL").is_some();
    let open_once = || {
        let _ = take_render_stats();
        let t = Instant::now();
        palette.open();
        kit_ui::render_now();
        kit_ui::render_now();
        let elapsed = t.elapsed().as_secs_f64() * 1000.0;
        if detail {
            for frame in take_render_stats() {
                eprintln!("opening {elapsed:.3} {frame:?}");
            }
        }
        elapsed
    };
    let open_cold_ms = open_once();
    let deadline = Instant::now() + Duration::from_secs(10);
    while w.driver().first_responder_class().as_deref() != Some("NSTextView") || palette.rows().is_empty() {
        assert!(Instant::now() < deadline, "palette did not focus / load recents");
        pump(0.005);
    }
    pump(0.05);
    let _ = take_render_stats();

    let (mut keystroke, mut results, mut total, mut latency, mut rows_n) = (vec![], vec![], vec![], vec![], vec![]);
    let mut renders_n = vec![];
    let mut phases: [Vec<f64>; 4] = Default::default();
    for (query_no, q) in QUERIES.iter().enumerate() {
        for (prefix, ch) in q.chars().enumerate() {
            let t = Instant::now();
            assert!(w.type_text(&ch.to_string()), "field focused");
            let action_ms = t.elapsed().as_secs_f64() * 1000.0;
            kit_ui::render_now();
            let (k_render, _, key_phases) = renders();
            let k = action_ms + k_render;
            let deadline = Instant::now() + Duration::from_secs(10);
            while palette.is_loading() {
                assert!(Instant::now() < deadline, "no results for {q:?}");
                pump(0.001);
            }
            let landed = t.elapsed().as_secs_f64() * 1000.0;
            kit_ui::render_now();
            let (r_render, n, ph) = renders();
            assert!(n >= 1, "results render");
            if detail {
                if query_no < 3 && prefix < 2 {
                    let layers = host.layer_identities();
                    eprintln!("after {query_no}/{prefix}: {} document nodes, {} with content, {} layers total",
                        layers.iter().filter(|n| n.surface != 0).count(),
                        layers.iter().filter(|n| n.surface != 0 && n.content.is_some()).count(),
                        kit_ui::testing::layer_tree(&host.ns_view()).len());
                }
                eprintln!("prefix {query_no} {prefix} {} {n} {:.3} {action_ms:.3} {k_render:.3} {r_render:.3} {:.3} {:.3} {:.3} {:.3} {:.3}",
                    palette.rows().len(), k + r_render, key_phases[1], key_phases[3], ph[1], ph[2], ph[3]);
            }
            for (v, x) in phases.iter_mut().zip(ph) {
                v.push(x);
            }
            keystroke.push(k);
            results.push(r_render);
            total.push(k + r_render);
            latency.push(landed - DEBOUNCE * 1000.0);
            rows_n.push(palette.rows().len() as f64);
            renders_n.push(n as f64);
        }
        // Clear the field for the next query (not measured).
        palette.set_query(String::new());
        kit_ui::render_now();
        pump(0.02);
        let _ = take_render_stats();
    }
    // Warm open/close (the ⌘F transition after the first one): open() → render, recents applied.
    let mut opens = vec![];
    for _ in 0..10 {
        palette.close();
        kit_ui::render_now();
        pump(0.35);
        opens.push(open_once());
        pump(0.1);
    }

    let mut r = Report::new("palette_bench");
    r.metric("vault_notes", notes as f64, "notes", None);
    r.metric("index_build_ms", build_ms, "ms", None);
    r.metric("keystrokes", total.len() as f64, "n", None);
    r.metric("open_cold_main_ms", open_cold_ms, "ms", None);
    r.metric("open_warm_main_ms_p95", percentile(&opens, 95.0), "ms", Some(8.0));
    r.metric("keystroke_main_ms_p50", percentile(&keystroke, 50.0), "ms", None);
    r.metric("keystroke_main_ms_p95", percentile(&keystroke, 95.0), "ms", Some(BUDGET_MS));
    r.metric("results_main_ms_p50", percentile(&results, 50.0), "ms", None);
    r.metric("results_main_ms_p95", percentile(&results, 95.0), "ms", Some(BUDGET_MS));
    r.metric("keystroke_to_results_main_ms_p50", percentile(&total, 50.0), "ms", None);
    r.metric("keystroke_to_results_main_ms_p95", percentile(&total, 95.0), "ms", Some(BUDGET_MS));
    r.metric("keystroke_to_results_main_ms_max", percentile(&total, 100.0), "ms", None);
    r.metric("worker_query_ms_p95 (latency − 250 ms debounce)", percentile(&latency, 95.0), "ms", Some(30.0));
    r.metric("rows_per_result_p50", percentile(&rows_n, 50.0), "rows", None);
    r.metric("renders_per_result_max", percentile(&renders_n, 100.0), "renders", None);
    for (name, v) in ["build", "layout", "reconcile", "commit"].iter().zip(&phases) {
        r.metric(&format!("results_{name}_ms_p50"), percentile(v, 50.0), "ms", None);
    }

    drop(w);
    host.close();
    drop(palette);
    let _ = std::process::Command::new("/usr/bin/defaults").args(["delete", SUITE]).output();
    if let Some(home) = std::env::var_os("HOME") {
        let _ = std::fs::remove_file(Path::new(&home).join("Library/Preferences").join(format!("{SUITE}.plist")));
    }
    let _ = std::fs::remove_dir_all(&root);
    // SAFETY: the token belongs to this process and is ended exactly once.
    unsafe { process.endActivity(&activity) };
    r.finish()
}

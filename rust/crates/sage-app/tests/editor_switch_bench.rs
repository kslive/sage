//! W15 SageEditor — editor perf bench on the REAL shared web view (offscreen TestWindow, main thread,
//! `harness = false`). Prints the shared `sage_bench` report «editor_bench» (scripts/bench.sh):
//!
//! - `editor_ready_ms`: `EditorHost::new` (pre-warm) → CodeMirror `ready` (budget 400 ms);
//! - `first_open_main_ms` / `first_open_visible_ms`: the first note after warm-up (budget 45 ms main);
//! - `note_switch_main_ms_p95_{10kb,1mb,5mb}`: main-thread time of one switch (open call + pending
//!   tail reply + load completion incl. the `sageSetDoc` hand-off) — budgets 12 ms (task) / 4 ms for
//!   1 MB (specs/05 §5.12);
//! - `note_switch_visible_ms_p95_{…}`: `open()` → the web view answers with the new document
//!   (budget 50 ms for 1 MB);
//! - `doc_message_main_ms_max_1mb`: Rust-side handling of one `doc` message of a 1 MB note (≤ 1 ms
//!   + copy; WebKit's message decoding happens before it, inside kit-ui).
//!
//! Run: `cargo test -p sage-app --release --test editor_switch_bench`.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;
use std::time::{Duration, Instant};

use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use sage_app::ui::editor::{EditorCallbacks, EditorDeps, EditorHost};
use sage_bench::{Report, percentile};
use sage_vault::{RelPath, Vault, VaultOptions};
use serde_json::Value;

const SUITE: &str = "dev.kslive.kit.tests.sage-editor-bench";
const ROUNDS: usize = 20;

fn pump_until(what: &str, timeout: f64, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        kit_ui::testing::pump(0.001);
    }
}

fn eval(host: &EditorHost, js: &str) -> Value {
    let out: Rc<RefCell<Option<Value>>> = Rc::default();
    let o = out.clone();
    host.web_controller().unwrap().evaluate_js(js, Some(Box::new(move |r| *o.borrow_mut() = Some(r.unwrap_or(Value::Null)))));
    pump_until(js, 10.0, || out.borrow().is_some());
    out.take().unwrap()
}

/// A realistic note of about `bytes`: headings, paragraphs (Cyrillic + Latin), lists, a table, code.
fn note(bytes: usize, seed: usize) -> String {
    let mut s = format!("# Заметка {seed}\n\n");
    let mut i = 0;
    while s.len() < bytes {
        s.push_str(&format!(
            "## Раздел {i}\n\nПараграф {i} с **жирным**, *курсивом* и [ссылкой](Notes/n{i}.md). Lorem ipsum dolor sit amet, consectetur adipiscing elit.\n\n- пункт {i}.1\n- [ ] задача {i}\n- [x] сделано {i}\n\n| a | b |\n| --- | --- |\n| {i} | {seed} |\n\n```rust\nfn f{i}() -> u32 {{ {i} }}\n```\n\n"
        ));
        i += 1;
    }
    s
}

struct Switch {
    main_ms: f64,
    visible_ms: f64,
}

/// JS `String.length` (UTF-16 code units).
fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn switch(host: &EditorHost, p: &RelPath, len: usize) -> Switch {
    let before = host.last_switch_stats();
    let t0 = Instant::now();
    host.open(Some(p.clone()));
    pump_until("loaded", 10.0, || host.last_switch_stats() != before && host.current().as_ref() == Some(p));
    // Evaluations run in order after `sageSetDoc`: once this cheap probe answers, the new document
    // is in the view (state set, first screens parsed and laid out).
    eval(host, "window.sageDocState().epoch");
    let visible_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let got = eval(host, "window.sageGetDoc().text.length").as_u64().unwrap_or(0) as usize;
    assert_eq!(got, len, "document not displayed");
    Switch { main_ms: host.last_switch_stats().unwrap().main_ms, visible_ms }
}

fn main() {
    let mtm = MainThreadMarker::new().expect("run with harness = false (main thread)");
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    kit_platform::identity::install_for_tests();
    // SAFETY: single-threaded at this point.
    unsafe { std::env::set_var("KIT_DEFAULTS_SUITE", SUITE) };

    let dir = tempfile::tempdir().unwrap();
    let sizes = [("10kb", 10 * 1024), ("1mb", 1024 * 1024), ("5mb", 5 * 1024 * 1024)];
    for (tag, n) in sizes {
        for k in 0..2 {
            fs::write(dir.path().join(format!("{tag}-{k}.md")), note(n, k)).unwrap();
        }
    }
    fs::write(dir.path().join("first.md"), note(10 * 1024, 9)).unwrap();
    let vault = Vault::open_with(dir.path(), VaultOptions { watch: false, ..Default::default() }).unwrap();
    vault.wait_ready(Duration::from_secs(5));
    let root = vault.root().to_path_buf();

    let mut r = Report::new("editor_bench");
    let t_launch = Instant::now();
    let host = EditorHost::new(EditorDeps::default(), EditorCallbacks::default());
    host.set_vault(Some(vault));
    let h = host.clone();
    let ui = Host::new(move || h.view());
    let win = TestWindow::new(&ui, Size::new(1180.0, 760.0));
    pump_until("ready", 20.0, || host.is_ready());
    r.metric("editor_ready_ms", t_launch.elapsed().as_secs_f64() * 1000.0, "ms", Some(400.0));
    win.pump(0.6);

    let first = RelPath::new("first.md").unwrap();
    let s = switch(&host, &first, js_len(&fs::read_to_string(root.join("first.md")).unwrap()));
    r.metric("first_open_main_ms", s.main_ms, "ms", Some(45.0));
    r.metric("first_open_visible_ms", s.visible_ms, "ms", None);

    for (tag, _) in sizes {
        let paths: Vec<RelPath> = (0..2).map(|k| RelPath::new(&format!("{tag}-{k}.md")).unwrap()).collect();
        let lens: Vec<usize> = (0..2).map(|k| js_len(&fs::read_to_string(root.join(format!("{tag}-{k}.md"))).unwrap())).collect();
        // Warm-up of this size (JIT, caches).
        switch(&host, &paths[0], lens[0]);
        switch(&host, &paths[1], lens[1]);
        let (mut main, mut vis) = (Vec::new(), Vec::new());
        for i in 0..ROUNDS {
            let k = i % 2;
            let s = switch(&host, &paths[k], lens[k]);
            main.push(s.main_ms);
            vis.push(s.visible_ms);
            win.pump(0.02);
        }
        let (main_budget, vis_budget) = match tag {
            "1mb" => (Some(4.0), Some(50.0)),
            "10kb" => (Some(4.0), Some(50.0)),
            _ => (Some(12.0), None),
        };
        r.metric(&format!("note_switch_main_ms_p50_{tag}"), percentile(&main, 50.0), "ms", None);
        r.metric(&format!("note_switch_main_ms_p95_{tag}"), percentile(&main, 95.0), "ms", main_budget);
        r.metric(&format!("note_switch_visible_ms_p50_{tag}"), percentile(&vis, 50.0), "ms", None);
        r.metric(&format!("note_switch_visible_ms_p95_{tag}"), percentile(&vis, 95.0), "ms", vis_budget);
        if tag == "1mb" {
            // Typing in a 1 MB note: one `doc` message per debounce; Rust-side handling time.
            host.reset_doc_message_stats();
            for i in 0..5 {
                eval(&host, &format!("window.sageInsertText('x{i}')"));
                win.pump(0.35);
            }
            host.flush_save();
            r.metric("doc_message_main_ms_max_1mb", host.doc_message_ms_max(), "ms", Some(1.0 + 1.0));
        }
    }
    drop(win);
    let _ = std::process::Command::new("defaults").args(["delete", SUITE]).status();
    if let Some(home) = std::env::var_os("HOME") {
        let _ = fs::remove_file(std::path::Path::new(&home).join(format!("Library/Preferences/{SUITE}.plist")));
    }
    r.finish();
}

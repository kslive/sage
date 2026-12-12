//! W15 SageEditor — offscreen integration tests with the REAL shared `WKWebView` + CodeMirror bundle,
//! in a never-shown kit-ui `TestWindow` (activation policy Prohibited, never key/activated). Main
//! thread, `harness = false`. Scratch defaults suite `KIT_DEFAULTS_SUITE` (fixed name, deleted at the
//! end); vaults are temp dirs.
//!
//! Covers WORK.md W15 acceptance: web view created once per window and survives note switches,
//! chat/Settings unmounts (instance id + `ready` count stable, no reload); spellcheck actually
//! toggles; no data loss on rapid switching with typing in flight (JS debounce tail) and on quit
//! (`flush_all`); external-change reconcile; image scheme (inside vs outside the vault); ⌘L quote;
//! ⌘J inline AI applied to the note through the real UI; link panel; outline toggle.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use sage_ai::{Agent, AgentConfig, Attachment, FakeProvider, FakeStep, StaticProviders};
use sage_app::ui::editor::{EditorCallbacks, EditorDeps, EditorHost};
use sage_vault::{RelPath, Vault, VaultOptions};
use serde_json::Value;

const SUITE: &str = "dev.kslive.kit.tests.sage-editor";

fn rel(p: &str) -> RelPath {
    RelPath::new(p).unwrap()
}

fn pump_until(what: &str, timeout: f64, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        kit_ui::testing::pump(0.01);
    }
}

fn eval(host: &EditorHost, js: &str) -> Value {
    let out: Rc<RefCell<Option<Value>>> = Rc::default();
    let o = out.clone();
    host.web_controller().expect("web view").evaluate_js(js, Some(Box::new(move |r| *o.borrow_mut() = Some(r.unwrap_or(Value::Null)))));
    pump_until(js, 5.0, || out.borrow().is_some());
    out.take().unwrap()
}

fn js_doc(host: &EditorHost) -> String {
    eval(host, "window.sageGetDoc().text").as_str().unwrap_or_default().to_owned()
}

/// Types like a user (CodeMirror `input` transaction → JS debounce → `doc` message).
fn type_in_editor(host: &EditorHost, s: &str) {
    eval(host, &format!("window.sageInsertText({})", serde_json::Value::String(s.to_owned())));
}

struct Fx {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    host: EditorHost,
    win: TestWindow,
    show_editor: Rc<Cell<bool>>,
    asks: Rc<RefCell<Vec<Option<Attachment>>>>,
    opened: Rc<RefCell<Vec<RelPath>>>,
}

impl Fx {
    fn new(files: &[(&str, &str)], agent: Option<Agent>) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        for (p, t) in files {
            let path = dir.path().join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, t).unwrap();
        }
        let vault = Vault::open_with(dir.path(), VaultOptions { watch: false, ..Default::default() }).unwrap();
        vault.wait_ready(Duration::from_secs(5));
        let root = vault.root().to_path_buf();
        let asks: Rc<RefCell<Vec<Option<Attachment>>>> = Rc::default();
        let opened: Rc<RefCell<Vec<RelPath>>> = Rc::default();
        let (a, o) = (asks.clone(), opened.clone());
        let cb = EditorCallbacks {
            on_ask_chat: Rc::new(move |q| a.borrow_mut().push(q)),
            on_open_note: Rc::new(move |p| o.borrow_mut().push(p)),
            ..Default::default()
        };
        let host = EditorHost::new(EditorDeps { agent }, cb);
        host.set_vault(Some(vault));
        host.set_vault_has_notes(true);
        let show_editor = Rc::new(Cell::new(true));
        let (h, show) = (host.clone(), show_editor.clone());
        let ui = Host::new(move || if show.get() { h.view() } else { Text::new("Settings").into_view() });
        let win = TestWindow::new(&ui, Size::new(1000.0, 700.0));
        pump_until("editor ready", 15.0, || host.is_ready());
        Fx { _dir: dir, root, host, win, show_editor, asks, opened }
    }

    fn open(&self, p: &str) {
        self.host.open(Some(rel(p)));
        let want = fs::read_to_string(self.root.join(p)).unwrap_or_default();
        pump_until("note pushed", 5.0, || js_doc(&self.host) == want);
    }

    fn disk(&self, p: &str) -> String {
        fs::read_to_string(self.root.join(p)).unwrap()
    }
}

fn main() {
    let mtm = MainThreadMarker::new().expect("run with harness = false (main thread)");
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    kit_platform::identity::install_for_tests();
    // SAFETY: single-threaded at this point (before any worker starts).
    unsafe { std::env::set_var("KIT_DEFAULTS_SUITE", SUITE) };
    let tests: [(&str, fn()); 10] = [
        ("web_view_created_once_and_survives_switch_and_settings", web_view_created_once_and_survives_switch_and_settings),
        ("spellcheck_actually_toggles", spellcheck_actually_toggles),
        ("rapid_switching_with_typing_in_flight_loses_nothing", rapid_switching_with_typing_in_flight_loses_nothing),
        ("flush_all_on_quit_saves_the_js_tail", flush_all_on_quit_saves_the_js_tail),
        ("external_change_reconciles_only_without_edits", external_change_reconciles_only_without_edits),
        ("image_scheme_serves_vault_images_only", image_scheme_serves_vault_images_only),
        ("ask_in_chat_sends_a_quote_with_lines", ask_in_chat_sends_a_quote_with_lines),
        ("inline_ai_cmd_j_applies_the_answer", inline_ai_cmd_j_applies_the_answer),
        ("link_panel_inserts_a_note_link", link_panel_inserts_a_note_link),
        ("outline_toggle_shows_headings", outline_toggle_shows_headings),
    ];
    let mut passed = 0;
    for (name, f) in tests {
        f();
        println!("test {name} ... ok");
        passed += 1;
    }
    let _ = std::process::Command::new("defaults").args(["delete", SUITE]).status();
    if let Some(home) = std::env::var_os("HOME") {
        let _ = fs::remove_file(Path::new(&home).join(format!("Library/Preferences/{SUITE}.plist")));
    }
    println!("\ntest result: ok. {passed} passed; 0 failed");
}

fn web_view_created_once_and_survives_switch_and_settings() {
    let f = Fx::new(&[("A.md", "# A\n\nalpha"), ("B.md", "# B\n\nbeta")], None);
    let id = f.host.web_instance_id().expect("pre-warmed");
    f.open("A.md");
    f.open("B.md");
    f.open("A.md");
    assert_eq!(f.host.web_instance_id(), Some(id));
    // Settings / chat replace the editor in the content area: the view unmounts, the web view lives.
    f.show_editor.set(false);
    invalidate();
    f.win.pump(0.2);
    f.show_editor.set(true);
    invalidate();
    f.win.pump(0.2);
    assert_eq!(f.host.web_instance_id(), Some(id), "web view recreated");
    assert_eq!(f.host.ready_count(), 1, "editor page reloaded");
    assert_eq!(js_doc(&f.host), "# A\n\nalpha", "document survives the remount");
    // No note → empty state; the web view stays warm underneath.
    f.host.open(None);
    f.win.pump(0.2);
    assert_eq!(f.host.web_instance_id(), Some(id));
    f.open("B.md");
    assert_eq!(f.host.ready_count(), 1);
}

fn spellcheck_actually_toggles() {
    let f = Fx::new(&[("A.md", "teh speling")], None);
    f.open("A.md");
    let attr = |f: &Fx| eval(&f.host, "document.querySelector('.cm-content').getAttribute('spellcheck')");
    f.host.set_spellcheck(true);
    assert_eq!(attr(&f), "true");
    f.host.set_spellcheck(false);
    assert_eq!(attr(&f), "false");
    f.host.set_spellcheck(true);
    f.open("A.md");
    f.host.open(None);
    f.win.pump(0.1);
    f.open("A.md");
    assert_eq!(attr(&f), "true", "setting survives a new document (fresh EditorState)");
}

fn rapid_switching_with_typing_in_flight_loses_nothing() {
    let names = ["n0.md", "n1.md", "n2.md"];
    let f = Fx::new(&names.iter().map(|n| (*n, "start")).collect::<Vec<_>>(), None);
    f.open("n0.md");
    // Typing then an IMMEDIATE switch: the edit sits in the 250 ms JS debounce — must be pulled.
    type_in_editor(&f.host, " typed-0");
    f.host.open(Some(rel("n1.md")));
    type_in_editor(&f.host, " lost?"); // lands in n0's doc (still displayed) or is dropped by the epoch
    f.win.pump(0.4);
    let mut expected: std::collections::HashMap<&str, String> = names.iter().map(|n| (*n, "start".to_owned())).collect();
    expected.insert("n0.md", f.disk("n0.md"));
    assert!(expected["n0.md"].contains("typed-0"), "debounce tail lost: {:?}", expected["n0.md"]);
    // Many fast switches with typing between them (no waits for the debounce).
    for i in 0..24 {
        let n = names[i % 3];
        f.open(n);
        type_in_editor(&f.host, &format!(" t{i}"));
        let shown = js_doc(&f.host);
        expected.insert(n, shown);
    }
    // No waiting for the debounce: the last edit is still in JS → flush_all pulls it.
    let done = Rc::new(Cell::new(false));
    let d = done.clone();
    f.host.flush_all(move || d.set(true));
    pump_until("flush_all", 3.0, || done.get());
    for n in names {
        assert_eq!(f.disk(n), expected[n], "{n}");
    }
}

fn flush_all_on_quit_saves_the_js_tail() {
    let f = Fx::new(&[("A.md", "body")], None);
    f.open("A.md");
    type_in_editor(&f.host, "quit-tail ");
    let done = Rc::new(Cell::new(false));
    let d = done.clone();
    f.host.flush_all(move || d.set(true));
    pump_until("flush_all done", 3.0, || done.get());
    assert!(f.disk("A.md").contains("quit-tail"), "{:?}", f.disk("A.md"));
}

fn external_change_reconciles_only_without_edits() {
    let f = Fx::new(&[("A.md", "v1")], None);
    f.open("A.md");
    fs::write(f.root.join("A.md"), "v2 from git").unwrap();
    f.host.on_external_change(&rel("A.md"));
    pump_until("reloaded", 3.0, || js_doc(&f.host) == "v2 from git");
    // With unsaved typing the user's version stays.
    type_in_editor(&f.host, "local ");
    f.win.pump(0.4); // doc message delivered, save debounce armed
    fs::write(f.root.join("A.md"), "v3 remote").unwrap();
    f.host.on_external_change(&rel("A.md"));
    f.win.pump(0.3);
    assert!(js_doc(&f.host).contains("local"));
}

/// 1×1 transparent PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01,
    0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn image_scheme_serves_vault_images_only() {
    let f = Fx::new(&[("A.md", "x")], None);
    fs::create_dir_all(f.root.join("assets")).unwrap();
    fs::write(f.root.join("assets/p.png"), PNG).unwrap();
    let big: Vec<u8> = PNG.iter().copied().chain(std::iter::repeat_n(0u8, 400 * 1024)).collect();
    fs::write(f.root.join("assets/big.png"), &big).unwrap();
    let outside = f.root.parent().unwrap().join(format!("outside-{}.png", std::process::id()));
    fs::write(&outside, PNG).unwrap();
    f.open("A.md");
    let load = |path: &Path| {
        let js = format!(
            "window.__img = 'pending'; (function(){{ const i = new Image(); i.onload = () => window.__img = 'ok:' + i.naturalWidth; i.onerror = () => window.__img = 'error'; i.src = 'sageimg://local/' + encodeURIComponent({}); }})(); 1",
            Value::String(path.to_string_lossy().into_owned())
        );
        eval(&f.host, &js);
        let mut state = String::new();
        pump_until("image settled", 5.0, || {
            state = eval(&f.host, "window.__img").as_str().unwrap_or_default().to_owned();
            state != "pending"
        });
        state
    };
    assert_eq!(load(&f.root.join("assets/p.png")), "ok:1");
    assert_eq!(load(&f.root.join("assets/big.png")), "ok:1", "large file read off main");
    assert_eq!(load(&outside), "error", "outside the vault must be refused");
    assert_eq!(load(&f.root.join("assets/missing.png")), "error");
    let _ = fs::remove_file(outside);
}

fn ask_in_chat_sends_a_quote_with_lines() {
    let f = Fx::new(&[("Plan.md", "first line\nsecond line\n\nother")], None);
    f.open("Plan.md");
    f.host.ask_in_chat(); // caret at the start → the paragraph under it
    pump_until("ask chat", 3.0, || !f.asks.borrow().is_empty());
    match f.asks.borrow()[0].clone() {
        Some(Attachment::Quote { note, lines, text }) => {
            assert_eq!(note, rel("Plan.md"));
            assert_eq!(lines, (1, 2));
            assert_eq!(text, "first line\nsecond line");
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn inline_ai_cmd_j_applies_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let provider = FakeProvider::cloud(vec![FakeStep::text("ИИ-вставка")]);
    let agent = Agent::new(AgentConfig::new(dir.path()), sage_tools::ToolRegistry::standard(), StaticProviders::new(Arc::new(provider)));
    let f = Fx::new(&[("A.md", "Начало.")], Some(agent));
    f.open("A.md");
    f.win.set_key_for_test(true);
    f.host.invoke_inline_ai();
    f.win.pump(0.3);
    // The prompt bar sits at the bottom centre (padding 20, ~42 pt tall).
    let d = f.win.driver();
    assert!(d.focus_text_field_at(Point::new(500.0, 700.0 - 41.0)), "prompt field not found at the bottom");
    assert!(f.win.type_text("продолжи текст"));
    f.win.key(kit_ui::prelude::Key::Return, Modifiers::NONE);
    pump_until("answer applied", 5.0, || js_doc(&f.host).contains("ИИ-вставка"));
    f.win.pump(0.5);
    f.host.flush_save();
    assert!(f.disk("A.md").contains("ИИ-вставка"), "{:?}", f.disk("A.md"));
    f.win.set_key_for_test(false);
}

fn link_panel_inserts_a_note_link() {
    let f = Fx::new(&[("A.md", "x"), ("Notes/Target note.md", "t")], None);
    f.open("A.md");
    eval(&f.host, "window.webkit.messageHandlers.sage.postMessage({type:'requestLink', rect:null}); 1");
    f.win.pump(0.4);
    let ui = f.win.host();
    // Note mode, then pick the note row.
    assert!(f.win.click_text(sage_core::localization::t(sage_core::localization::Key::SlashLinkNote)), "segmented «Заметка» not found");
    f.win.pump(0.3);
    assert!(ui.frame_of_text("Target note").is_some(), "note row not listed: {:?}", ui.texts());
    assert!(f.win.click_text("Target note"));
    pump_until("link inserted", 3.0, || js_doc(&f.host).contains("](<Notes/Target note.md>)"));
}

fn outline_toggle_shows_headings() {
    let f = Fx::new(&[("A.md", "# Title\n\nwords here\n\n## Part two\n")], None);
    f.open("A.md");
    let was = f.host.outline_open();
    if was {
        f.host.toggle_outline();
    }
    f.host.toggle_outline();
    pump_until("outline computed", 3.0, || f.host.outline().headings.len() == 2);
    f.win.pump(0.2);
    assert!(f.win.host().frame_of_text("Part two").is_some(), "rail not rendered: {:?}", f.win.host().texts());
    f.host.toggle_outline();
    f.win.pump(0.2);
    assert!(f.win.host().frame_of_text("Part two").is_none());
    let _ = f.opened.borrow().len();
}

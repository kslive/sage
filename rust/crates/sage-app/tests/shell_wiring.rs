//! Offscreen integration tests of the shell WIRING (`wiring::install_screens` with the real screens:
//! the shared CodeMirror `WKWebView` editor, the chat panel on a real agent runtime with scripted
//! `FakeProvider`s, the engine switcher, voice input on a fake recognizer, Settings): sidebar-footer
//! engine switch, mic → voice overlay → send, live-QA verbs driving the editor and the chat, folder
//! rename keeping the open note (and its chat scope), the editor surviving Settings, AI edits of the
//! open note reaching the editor (no stale save over them), an agent folder rename (and its undo)
//! keeping the open note with unsaved typing, and the local model unloading on an engine switch.
//!
//! Parked, never-key windows (`kit_ui::testing::TestWindow`), activation policy Prohibited, no network
//! (cloud endpoints on a closed port), no microphone (fixture audio), a scratch defaults suite deleted
//! at the end, temp vaults/support dirs. Main thread, `harness = false`:
//! `cargo test -p sage-app --test shell_wiring [-- <filter>]`.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use kit_cloud::{CloudClient, CloudEndpoints};
use kit_secrets::{SecretStore, SystemKeychain};
use kit_ui::events::Key as KeyCode;
use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use sage_ai::engine::{AiEngine, EngineConfig, EngineStore};
use sage_ai::{Agent, AgentConfig, FakeProvider, FakeStep, Role, StaticProviders};
use sage_ai::models::{ModelsConfig, ModelsService, catalog};
use sage_app::model::{AppModel, AppView, ChatPort, EditorPort, ModelOptions, SettingsTab};
use sage_app::qa::SageQa;
use sage_app::services::Services;
use sage_app::ui::editor::EditorHost;
use sage_app::wiring::{ShellChat, Wired, install_screens};
use sage_core::chat_model::ChatContext;
use sage_core::localization::{AppLanguage, Key, set_language, t};
use sage_core::secrets::{DEEPSEEK_KEY_ACCOUNT, Secrets};
use sage_core::settings::Settings;
use sage_core::test_support::{ScratchSuite, clear_suite, install_identity};
use sage_speech::testing::{FakeHandle, FakeRecognizer, fast_timing, install_giga, tone};
use sage_speech::{FixedMicPermission, FixtureSource, SpeechBackends, SpeechPrefs, SpeechService};
use sage_tools::{Scope, ToolRegistry};
use sage_vault::{RelPath, TrashPolicy};

const W: f64 = 1180.0;
const H: f64 = 760.0;

static SUITE: LazyLock<ScratchSuite> = LazyLock::new(|| {
    install_identity();
    let s = ScratchSuite::new("shell-wiring");
    // SAFETY: first statement of main, before any other thread reads the environment.
    unsafe { std::env::set_var("SAGE_DEFAULTS_SUITE", s.name()) };
    s
});
static SECRETS: LazyLock<SecretStore> = LazyLock::new(|| {
    let id = install_identity();
    let dir = std::env::temp_dir().join(format!("sage-shell-wiring-secrets-{}", std::process::id()));
    SecretStore::new(sage_core::secrets::config_for(id, dir), kit_platform::prefs::standard(), Box::new(SystemKeychain))
});

fn rel(s: &str) -> RelPath {
    RelPath::new(s).unwrap()
}

fn write(root: &Path, p: &str, text: &str) {
    let f = root.join(p);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(f, text).unwrap();
}

fn read(root: &Path, p: &str) -> String {
    std::fs::read_to_string(root.join(p)).unwrap_or_default()
}

/// Answers every request with `text`.
fn echo(text: &'static str) -> Arc<FakeProvider> {
    Arc::new(FakeProvider::from_fn(FakeProvider::engine_ref(AiEngine::Local), FakeProvider::local_caps(), move |_, _| FakeStep::text(text)))
}

/// One scripted turn: `steps` in order, then a plain answer for every later request.
fn script(steps: Vec<FakeStep>) -> Arc<FakeProvider> {
    let steps = Arc::new(steps);
    Arc::new(FakeProvider::from_fn(FakeProvider::engine_ref(AiEngine::Local), FakeProvider::local_caps(), move |_, i| {
        steps.get(i).cloned().unwrap_or_else(|| FakeStep::text("Готово."))
    }))
}

struct Env {
    _dir: tempfile::TempDir,
    root: PathBuf,
    model: Rc<AppModel>,
    wired: Wired,
    engines: EngineStore,
    host: Host,
    w: TestWindow,
}

impl Env {
    fn new(provider: Arc<FakeProvider>) -> Env {
        Env::with_host(provider, None)
    }

    /// `model_host`: the app's resident-model host (unload policy tests; never loads weights here).
    fn with_host(provider: Arc<FakeProvider>, model_host: Option<kit_llm::ModelHost>) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Vault");
        write(&root, "Alpha/one.md", "# one\n\n- молоко\n");
        write(&root, "Alpha/two.md", "# two\n");
        write(&root, "Beta/three.md", "# three\n");
        write(&root, "root.md", "# root\n");

        let d = kit_platform::prefs::standard();
        clear_suite(SUITE.name(), d);
        Secrets(&SECRETS).delete(DEEPSEEK_KEY_ACCOUNT);
        Settings.set_onboarded(true);
        Settings.set_language(AppLanguage::Ru);
        Settings.set_whats_new_version(Some(sage_core::APP_VERSION));
        Settings.set_vault(&root);
        // Local model «installed» (1.x parity rule), voice = GigaAM installed.
        d.set_string(sage_core::keys::MODEL_LLM, catalog::SWIFT_DEFAULT_ID);
        let models_root = dir.path().join("models");
        let mdir = kit_llm::hub::model_dir(&models_root, catalog::spec(catalog::SWIFT_DEFAULT_ID).unwrap().repo);
        std::fs::create_dir_all(&mdir).unwrap();
        std::fs::write(mdir.join("config.json"), "{}").unwrap();
        std::fs::write(mdir.join("model.safetensors"), "w").unwrap();
        let support = dir.path().join("support");
        install_giga(&support).unwrap();
        sage_core::settings::SettingsOn::new(d).set_speech_model(sage_speech::catalog::KitCatalog::GIGAAM_ID);

        let engines = EngineStore::new(EngineConfig {
            defaults: d,
            secrets: Secrets(&SECRETS),
            client: CloudClient::with_endpoints(CloudEndpoints::under("http://127.0.0.1:9")),
            models: ModelsService::new(ModelsConfig::new(&models_root)),
        });
        engines.select(AiEngine::Local);
        let mut rec = FakeRecognizer::new(false);
        rec.live_decode = "привет мир".into();
        *rec.final_result.lock().unwrap() = Ok("привет мир".into());
        let rec = Arc::new(rec);
        let speech = SpeechService::with_backends(
            sage_speech::asr_config(&support, true),
            SpeechPrefs::App,
            SpeechBackends {
                recognizer: Some(Arc::new(FakeHandle(rec))),
                audio: {
                    let samples = tone(4.0, 0.2);
                    Arc::new(move || Box::new(FixtureSource::new(samples.clone(), 320, Some(Duration::from_millis(1)))) as Box<dyn sage_speech::AudioSource>)
                },
                permission: Arc::new(FixedMicPermission { authorized: true, grant: true }),
                timing: fast_timing(),
            },
        );
        let agent = Agent::new(AgentConfig::new(&support), ToolRegistry::standard(), StaticProviders::new(provider));
        let services = Services { agent: Some(agent), engines: Some(engines.clone()), models: None, speech: Some(speech), model_host };
        let model = AppModel::new(
            services,
            ModelOptions { git_forced_off: true, system_dark: true, trash: TrashPolicy::Dir(dir.path().join("trash")) },
        );
        let wired = install_screens(&model, None);
        model.start();
        let m = model.clone();
        let host = Host::new(move || sage_app::ui::shell::root_view(&m));
        let w = TestWindow::new(&host, Size { width: W, height: H });
        w.set_key_for_test(true);
        let root = model.vault_root.get().expect("vault bound");
        let env = Env { _dir: dir, root, model, wired, engines, host, w };
        env.until("tree + editor ready", 20.0, |e| e.model.tree.with(|t| t.generation) > 0 && e.editor().is_ready());
        env
    }

    fn pump(&self, s: f64) {
        self.w.pump(s);
    }

    fn until(&self, what: &str, secs: f64, cond: impl Fn(&Env) -> bool) {
        let deadline = Instant::now() + Duration::from_secs_f64(secs);
        while !cond(self) {
            assert!(Instant::now() < deadline, "timed out: {what}");
            self.w.pump(0.02);
        }
        self.w.pump(0.02);
    }

    fn editor(&self) -> EditorHost {
        self.wired.editor.clone().expect("editor wired")
    }

    fn chat(&self) -> Rc<ShellChat> {
        self.wired.chat.clone().expect("chat wired")
    }

    fn panel(&self) -> sage_app::ui::chat::panel::ChatPanelHandle {
        self.chat().handle().expect("chat panel built on vault bind")
    }

    fn click_id(&self, id: impl std::hash::Hash + std::fmt::Debug) {
        let f = self.host.frame_of_id(&id).unwrap_or_else(|| panic!("no view with id {id:?}"));
        self.w.click(Point { x: f.origin.x + f.size.width / 2.0, y: f.origin.y + f.size.height / 2.0 });
        self.pump(0.05);
    }

    fn open_note(&self, p: &str) {
        self.model.open_note(&rel(p));
        self.until("note loaded", 10.0, |e| e.editor().loaded() == Some(rel(p)));
    }

    /// The JS document (what the user sees), not Rust's debounced copy.
    fn js_doc(&self) -> String {
        let out: Rc<RefCell<Option<String>>> = Rc::default();
        let o = out.clone();
        self.editor().web_controller().expect("web view").evaluate_js(
            "window.sageGetDoc().text",
            Some(Box::new(move |r| *o.borrow_mut() = Some(r.ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()))),
        );
        self.until("js doc", 5.0, |_| out.borrow().is_some());
        out.take().unwrap()
    }

    fn messages(&self) -> Vec<(Role, String)> {
        self.panel().borrow().messages.borrow().messages().map(|m| (m.role, m.text.clone())).collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.w.set_key_for_test(false);
        if let Some(h) = self.chat().handle() {
            h.borrow_mut().dispose();
        }
    }
}

// ---------------------------------------------------------------- tests

/// The sidebar footer is SageEngines' `engine_footer` (not the shell's model label): its menu switches
/// the global engine; Settings › ИИ shows the engine cards.
fn engine_footer_switches_engine() {
    let e = Env::new(echo("ok"));
    e.engines.select(AiEngine::DeepSeek);
    e.pump(0.1);
    assert!(e.host.frame_of_id("engine-footer").is_some(), "engine footer in the sidebar");
    assert!(e.host.frame_of_text("DeepSeek").is_some(), "footer shows the selected engine");
    e.click_id("engine-footer");
    e.until("engine menu", 2.0, |e| e.host.frame_of_id("engine-menu").is_some());
    e.click_id(("engine", "local"));
    e.until("engine switched", 2.0, |e| e.engines.snapshot().selected == AiEngine::Local);
    e.until("footer follows", 2.0, |e| e.host.frame_of_id("engine-menu").is_none() && e.host.frame_of_text(e.engines.snapshot().local.display).is_some());
    assert_eq!(kit_platform::prefs::standard().string(sage_core::keys::AI_ENGINE).as_deref(), Some("local"), "global choice stored");
    // Settings › ИИ hosts the engine cards (empty before the wiring).
    e.model.open_settings(SettingsTab::Ai);
    e.pump(0.1);
    assert!(e.host.frame_of_text(t(Key::SettingsEngineLocalModels)).is_some(), "Settings › ИИ engine cards");
}

/// A full-size titlebar used to inset the entire file pane by 32 pt. Logical
/// text frames alone still passed while the model and gear were off screen.
fn sidebar_footer_below_titlebar() {
    use objc2_app_kit::{NSScrollView, NSView};
    fn pane(v: &NSView, size: Size) -> Option<objc2::rc::Retained<NSScrollView>> {
        if let Some(s) = v.downcast_ref::<NSScrollView>() {
            let frame = s.frame().size;
            if (frame.width - size.width).abs() < 1.0 && (frame.height - size.height).abs() < 1.0 {
                return Some(objc2::Message::retain(s));
            }
        }
        v.subviews().iter().find_map(|child| pane(&child, size))
    }

    let delayed = FakeProvider::from_fn(
        FakeProvider::engine_ref(AiEngine::Local),
        FakeProvider::local_caps(),
        |_, _| FakeStep::text("Готово."),
    )
    .with_delay(Duration::from_millis(650));
    let e = Env::new(Arc::new(delayed));
    let window = e.w.window();
    window.setStyleMask(kit_ui::appkit::window::style_mask(true));
    window.setTitlebarAppearsTransparent(true);
    e.engines.select(AiEngine::DeepSeek);
    e.model.replaying_showcase.set(true);
    e.pump(0.35);
    assert!(e.host.frame_of_text(t(Key::WnFastTitle)).is_some());
    e.model.replaying_showcase.set(false);
    for (width, height, side) in [(1198.0, 819.0, 319.0), (920.0, 620.0, 200.0), (1400.0, 900.0, 380.0)] {
        e.model.set_sidebar_width(side);
        e.w.live_resize([Size { width, height }], |_| {});
        e.pump(0.4);
        let view = e.host.ns_view();
        let scroll = pane(&view, Size { width: side, height }).expect("full-height file pane");
        let visible = scroll.documentVisibleRect();
        println!("sidebar {side}×{height}, native viewport {visible:?}");
        assert_eq!(scroll.contentInsets().top, 0.0);
        assert_eq!(visible.origin.y, 0.0);
        assert_eq!(visible.size.height, height);
        assert!(!scroll.automaticallyAdjustsContentInsets());
        assert_eq!(scroll.verticalScrollElasticity(), objc2_app_kit::NSScrollElasticity::None);
        assert_eq!(scroll.horizontalScrollElasticity(), objc2_app_kit::NSScrollElasticity::None);
        let engine = e.host.frame_of_id("engine-footer").expect("engine switcher");
        let label = e.host.frame_of_text("DeepSeek").expect("cloud label");
        e.w.driver().move_to(Point::new(label.mid_x(), label.mid_y()));
        assert!(kit_ui::testing::cursor_is(Cursor::PointingHand));
        e.w.driver().move_to(Point::new(side - 1.0, height / 2.0));
        assert!(kit_ui::testing::cursor_is(Cursor::ResizeLeftRight));
        e.w.driver().move_to(Point::new(width - 100.0, height / 2.0));
        assert!(kit_ui::testing::cursor_is(Cursor::Arrow));
        assert!(engine.max_y() <= height && engine.min_y() > height - 60.0);
        assert!(label.max_y() < height && label.min_y() >= engine.min_y());
        if let Some(dir) = std::env::var_os("SAGE_FOOTER_FRAMES").map(PathBuf::from) {
            std::fs::create_dir_all(&dir).unwrap();
            let image = kit_ui::testing::capture_presentation(&e.host, 2.0).unwrap();
            image.write_png(&dir.join(format!("sidebar-{width}.png"))).unwrap();
        }
        e.click_id("engine-footer");
        e.until("footer clickable", 2.0, |e| e.host.frame_of_id("engine-menu").is_some());
        e.w.click(Point::new(width - 100.0, height / 2.0));
        e.until("outside click closed menu", 2.0, |e| e.host.frame_of_id("engine-menu").is_none());
        e.click_id("engine-footer");
        e.until("footer reopened", 2.0, |e| e.host.frame_of_id("engine-menu").is_some());
        e.w.key(KeyCode::Escape, Modifiers::NONE);
        e.until("Escape closed menu", 2.0, |e| e.host.frame_of_id("engine-menu").is_none());
        // The gear is at the trailing edge of the same row. Hit its actual
        // window coordinates rather than activating its action directly.
        let gear_x = side - sage_app::ui::sidebar::FOOTER_PAD_X - sage_app::ui::sidebar::FOOTER_GEAR / 2.0;
        e.w.driver().move_to(Point::new(gear_x, engine.mid_y()));
        assert!(kit_ui::testing::cursor_is(Cursor::PointingHand));
        e.w.click(Point::new(gear_x, engine.mid_y()));
        e.until("gear opened settings", 2.0, |e| e.model.router.view.get() == AppView::Settings);
        e.model.go(AppView::Editor);
        e.pump(0.3);
    }
    // Test a native WebKit editor and the chat's own Escape handler too.
    e.open_note("Alpha/one.md");
    let note = e.js_doc();
    e.click_id("engine-footer");
    e.until("menu above editor", 2.0, |e| e.host.frame_of_id("engine-menu").is_some());
    e.w.click(Point::new(700.0, 450.0));
    e.until("click over WebKit closed menu", 2.0, |e| e.host.frame_of_id("engine-menu").is_none());
    assert_eq!(e.js_doc(), note);
    e.model.go(AppView::Chat);
    e.pump(0.35);
    e.chat().send_text("Привет".into());
    e.until("answer running", 2.0, |e| e.panel().borrow().is_running());
    e.click_id("engine-footer");
    e.until("menu above chat", 2.0, |e| e.host.frame_of_id("engine-menu").is_some());
    e.w.key(KeyCode::Escape, Modifiers::NONE);
    e.until("Escape in chat closed menu", 2.0, |e| e.host.frame_of_id("engine-menu").is_none());
    assert!(e.model.router.view.get() == AppView::Chat);
    assert!(e.panel().borrow().is_running(), "Escape belongs to the menu, not to the running answer");
    e.until("answer finished", 5.0, |e| !e.panel().borrow().is_running());
    assert!(e.host.frame_of_text("Готово.").is_some());
}

/// Mic in the chat composer → voice overlay with live text → Return (✓) sends the dictated text as a
/// user message; the answer arrives.
fn voice_overlay_from_mic_sends() {
    let e = Env::new(echo("Слышу."));
    e.model.open_chat(ChatContext::Vault);
    e.pump(0.1);
    assert!(e.panel().borrow().mic_available, "voice available (GigaAM installed + selected)");
    e.click_id("mic");
    e.until("overlay", 5.0, |e| e.panel().borrow().voice_active());
    e.until("live text", 5.0, |e| e.host.frame_of_text("привет мир").is_some());
    assert!(e.host.frame_of_id("composer-field").is_none(), "composer hidden under the overlay");
    assert!(e.w.key(KeyCode::Return, Modifiers::NONE), "Return = ✓ handled by the overlay");
    e.until("sent + answered", 10.0, |e| !e.panel().borrow().is_running() && e.messages().len() >= 2);
    let msgs = e.messages();
    assert_eq!(msgs[0], (Role::User, "привет мир".to_owned()));
    assert_eq!(msgs[1], (Role::Assistant, "Слышу.".to_owned()));
    e.until("overlay gone", 3.0, |e| !e.panel().borrow().voice_active());
}

/// Runs an async QA verb to completion.
fn qa_async(e: &Env, qa: &SageQa, verb: &str, arg: &str) -> Result<String, String> {
    let out: Rc<RefCell<Option<Result<String, String>>>> = Rc::default();
    let o = out.clone();
    assert!(qa.start_verb(verb, arg, Box::new(move |r| *o.borrow_mut() = Some(r))), "{verb} is an async verb");
    e.until(verb, 15.0, |_| out.borrow().is_some());
    out.take().unwrap()
}

/// Polls a sync QA verb like kit-qa's `until:`.
fn qa_until(e: &Env, qa: &SageQa, verb: &str, arg: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match qa.exec_verb(verb, arg).expect("a Sage verb") {
            Ok(s) => return s,
            Err(err) => assert!(Instant::now() < deadline, "{verb}:{arg} never passed: {err}"),
        }
        e.pump(0.05);
    }
}

/// Live-QA verbs drive the editor (open → ready → insert → text → saved) and the chat (open-chat →
/// chat-send → wait:chat-idle → assert-chat:idle → assert-last-tool), plus tree:move.
fn qa_verbs_drive_editor_and_chat() {
    let e = Env::new(script(vec![FakeStep::call("call_1", "list", serde_json::json!({"path": "Alpha"})), FakeStep::text("В папке Alpha две заметки.")]));
    let qa = SageQa::new(e.model.clone());
    assert!(qa.exec_verb("open", "Alpha/one.md").unwrap().is_ok());
    let ready = qa_until(&e, &qa, "assert-editor-ready", "");
    assert!(ready.contains("Alpha/one.md"), "{ready}");
    assert!(qa.exec_verb("editor-insert", "QA42 ").unwrap().is_ok());
    qa_until(&e, &qa, "assert-editor-text", "~*QA42*");
    e.until("insert saved", 5.0, |e| read(&e.root, "Alpha/one.md").contains("QA42"));
    assert!(qa.exec_verb("assert-editor-text", "~*nope*").unwrap().is_err());

    assert_eq!(qa.exec_verb("open-chat", "Alpha").unwrap(), Ok("chat of Alpha".into()));
    assert_eq!(qa.exec_verb("assert-route", "chat").unwrap(), Ok("chat".into()));
    assert!(qa.exec_verb("chat-send", "Что лежит в этой папке?").unwrap().is_ok());
    let deadline = Instant::now() + Duration::from_secs(15);
    while qa.wait_until("chat-idle") != Some(true) {
        assert!(Instant::now() < deadline, "wait:chat-idle");
        e.pump(0.05);
    }
    assert!(qa.exec_verb("assert-chat", "idle").unwrap().is_ok(), "{:?}", qa.exec_verb("assert-chat", "idle"));
    assert_eq!(qa.exec_verb("assert-last-tool", "*list*").unwrap(), Ok("last tool list".into()));
    assert!(qa.exec_verb("assert-last-tool", "edit").unwrap().is_err());

    // tree:move goes through the shell: the open note follows it.
    e.model.go(AppView::Editor);
    let r = qa_async(&e, &qa, "tree", "move:Alpha/one.md=Beta");
    assert_eq!(r, Ok("moved Alpha/one.md → Beta/one.md".into()));
    assert_eq!(e.model.router.selected.get(), Some(rel("Beta/one.md")));
    qa_until(&e, &qa, "assert-editor-ready", "");
    assert_eq!(qa.wait_until("idle"), Some(true));
    assert_eq!(qa.wait_until("model-loaded"), Some(false), "no model host in tests");
}

/// PLAN §11 end to end: a folder rename keeps its open note open (unsaved text intact, saved to the new
/// path) and its chats follow (visible scope + stored session context).
fn folder_rename_keeps_note_and_chat_scope() {
    let e = Env::new(echo("ok"));
    e.open_note("Alpha/one.md");
    // A stored chat scoped to the folder.
    e.model.ask_about(&rel("Alpha"));
    e.pump(0.1);
    assert_eq!(e.panel().borrow().scope, Scope::Folder(rel("Alpha")));
    e.chat().send_text("что тут?".into());
    e.until("answered", 10.0, |e| !e.panel().borrow().is_running() && e.messages().len() >= 2);
    let session = e.panel().borrow().session;
    e.model.go(AppView::Editor);
    // Unsaved typing in flight.
    e.editor().insert_text("несохранённое ");
    let closed = Cell::new(false);
    e.model.rename(&rel("Alpha"), "Renamed");
    e.until("renamed", 10.0, |e| {
        closed.set(closed.get() || e.model.router.selected.with(Option::is_none));
        !e.model.has_moves_in_flight() && e.editor().loaded() == Some(rel("Renamed/one.md"))
    });
    assert!(!closed.get(), "the note never closed");
    assert_eq!(e.model.router.selected.get(), Some(rel("Renamed/one.md")));
    assert!(e.js_doc().contains("несохранённое"), "unsaved text kept");
    e.until("saved at the new path", 5.0, |e| read(&e.root, "Renamed/one.md").contains("несохранённое"));
    assert!(!e.root.join("Alpha").exists(), "no resurrected old path");
    assert_eq!(e.panel().borrow().scope, Scope::Folder(rel("Renamed")), "visible chat scope follows");
    let want = e.root.join("Renamed").to_string_lossy().into_owned();
    e.until("stored chat re-pointed", 5.0, |e| {
        let meta = e.panel().borrow().services().agent.sessions().meta(session);
        matches!(meta.map(|m| m.context), Some(ChatContext::Folder { path, .. }) if path == want)
    });
}

/// Settings is layered over a real CodeMirror web view. AppKit cursor rects of
/// an alpha-zero text view can still win after an otherwise correct button hit.
fn settings_over_editor_cursor() {
    let e = Env::new(echo("ok"));
    let web = e.editor().web_controller().expect("warm web view");
    let wk: &objc2_app_kit::NSView = web.ns_view();
    assert!(wk.isHiddenOrHasHiddenAncestor(), "editor cursor under the empty state");
    e.open_note("Alpha/two.md");
    assert!(!wk.isHiddenOrHasHiddenAncestor());
    let id = e.editor().web_instance_id();
    for pass in 0..2 {
        if pass == 1 {
            e.model.go(AppView::Chat);
            e.pump(0.35);
            assert!(wk.isHiddenOrHasHiddenAncestor(), "text cursor under chat");
        }
        e.model.open_settings(SettingsTab::Appearance);
        e.pump(0.4);
        assert!(wk.isHiddenOrHasHiddenAncestor(), "text cursor under settings");
        let probe = |p| {
            Cursor::IBeam.set();
            e.w.driver().move_to(p);
            e.pump(0.016);
            assert!(kit_ui::testing::cursor_is(Cursor::PointingHand), "cursor at {p:?}");
        };
        let probe_rect = |r: Rect| {
            probe(Point::new(r.mid_x(), r.mid_y()));
            probe(Point::new(r.mid_x(), r.min_y() + 6.0));
            probe(Point::new(r.min_x() + 12.0, r.max_y() - 9.0));
            probe(Point::new(r.max_x() - 8.0, r.mid_y()));
        };
        for tab in SettingsTab::ALL {
            probe_rect(e.host.frame_of_id(("settings.tab", tab.raw())).unwrap());
        }
        for key in [Key::ThemeDark, Key::ThemeLight, Key::ThemeAuto] {
            let r = e.host.frame_of_text(t(key)).unwrap();
            probe(Point::new(r.mid_x(), r.mid_y()));
            probe(Point::new(r.mid_x(), r.mid_y() - 42.0));
        }
        let swatch = e.host.frame_of_id(("settings.accent", "coral")).unwrap();
        for i in 0..5 {
            probe(Point::new(swatch.mid_x() - f64::from(i) * 33.0, swatch.mid_y()));
        }
        let caption = e.host.frame_of_text(t(Key::SettingsAccent)).unwrap();
        Cursor::IBeam.set();
        e.w.driver().move_to(Point::new(caption.mid_x(), caption.mid_y()));
        assert!(kit_ui::testing::cursor_is(Cursor::Arrow));
        e.model.go(AppView::Editor);
        e.pump(0.35);
        assert!(!wk.isHiddenOrHasHiddenAncestor());
        assert_eq!(id, e.editor().web_instance_id());
    }
}

/// The shared editor web view stays alive while Settings is open: same instance, no reload, unsaved
/// text intact after coming back.
fn editor_survives_settings() {
    let e = Env::new(echo("ok"));
    e.open_note("Alpha/two.md");
    let (id, ready) = (e.editor().web_instance_id(), e.editor().ready_count());
    e.editor().insert_text("ещё не сохранено ");
    e.model.open_settings(SettingsTab::General);
    e.pump(0.3);
    assert_eq!(e.model.router.view.get(), AppView::Settings);
    e.model.go(AppView::Editor);
    e.pump(0.1);
    assert_eq!(e.editor().web_instance_id(), id, "same WKWebView");
    assert_eq!(e.editor().ready_count(), ready, "never reloaded");
    assert_eq!(e.editor().loaded(), Some(rel("Alpha/two.md")));
    assert!(e.js_doc().contains("ещё не сохранено"), "unsaved text intact");
    e.until("saved", 5.0, |e| read(&e.root, "Alpha/two.md").contains("ещё не сохранено"));
}

/// An AI edit of the OPEN note (Sage's own write: no watcher event) reaches the editor through the
/// chat's `notes_changed` hook; typing afterwards saves on top of the AI's text (no stale overwrite).
fn ai_edit_of_open_note_reaches_editor() {
    let e = Env::new(script(vec![
        FakeStep::call("call_r", "read", serde_json::json!({"path": "Alpha/one.md"})),
        FakeStep::call("call_e", "edit", serde_json::json!({"path": "Alpha/one.md", "edits": [{"old": "- молоко", "new": "- молоко 2 л"}]})),
        FakeStep::text("Готово."),
    ]));
    e.open_note("Alpha/one.md");
    e.model.open_chat(ChatContext::Vault);
    e.chat().send_text("поправь молоко".into());
    e.until("turn done", 10.0, |e| !e.panel().borrow().is_running() && e.messages().len() >= 2);
    assert!(read(&e.root, "Alpha/one.md").contains("молоко 2 л"), "AI edit on disk");
    e.until("editor reloaded", 5.0, |e| e.editor().text().is_some_and(|t| t.contains("молоко 2 л")));
    assert!(e.js_doc().contains("молоко 2 л"), "the user sees the AI's text");
    e.model.go(AppView::Editor);
    e.editor().insert_text("после ИИ ");
    e.until("typing saved on top", 5.0, |e| {
        let f = read(&e.root, "Alpha/one.md");
        f.contains("после ИИ") && f.contains("молоко 2 л")
    });
}

/// The agent renames the folder holding the open note (folder rename = confirm in the dock) while the
/// user has unsaved typing: the note stays open at its new path with no close in between and the
/// typing is kept and saved there (`ChatHooks::agent_moves` → `AppModel`); undoing the answer moves
/// the folder back and the note follows again.
fn agent_folder_rename_keeps_open_note() {
    let e = Env::new(script(vec![
        FakeStep::call("call_m", "rename", serde_json::json!({"path": "Alpha", "new_name": "Renamed"})),
        FakeStep::text("Переименовал."),
    ]));
    e.open_note("Alpha/one.md");
    e.model.open_chat(ChatContext::Vault);
    e.chat().send_text("переименуй папку Alpha".into());
    e.until("confirm asked", 10.0, |e| matches!(e.panel().borrow().dock, Some(sage_app::ui::chat::panel::Dock::Confirm { .. })));
    let id = match &e.panel().borrow().dock {
        Some(sage_app::ui::chat::panel::Dock::Confirm { id, .. }) => id.clone(),
        _ => unreachable!(),
    };
    assert!(!e.model.has_moves_in_flight(), "no guard while the dock waits for the user");
    // Unsaved typing while the dock waits, then «Переименовать».
    e.model.go(AppView::Editor);
    e.editor().insert_text("несохранённое ");
    e.panel().borrow_mut().confirm(&id, true);
    let closed = Cell::new(false);
    e.until("renamed by the agent", 10.0, |e| {
        closed.set(closed.get() || e.model.router.selected.with(Option::is_none));
        !e.panel().borrow().is_running() && !e.model.has_moves_in_flight() && e.editor().loaded() == Some(rel("Renamed/one.md"))
    });
    assert!(!closed.get(), "the open note never closed");
    assert!(e.root.join("Renamed/one.md").is_file() && !e.root.join("Alpha").exists());
    assert_eq!(e.model.router.selected.get(), Some(rel("Renamed/one.md")));
    assert!(e.js_doc().contains("несохранённое"), "unsaved typing kept");
    e.until("saved at the new path", 5.0, |e| read(&e.root, "Renamed/one.md").contains("несохранённое"));
    assert!(!e.root.join("Alpha").exists(), "no resurrected old path");

    // «Отменить изменения ответа»: the folder moves back, the note follows (reversed pairs).
    let answer = e.panel().borrow().messages.borrow().last_answer().map(|m| m.id).expect("answer");
    e.panel().borrow_mut().undo_turn(answer);
    e.until("undone", 10.0, |e| {
        closed.set(closed.get() || e.model.router.selected.with(Option::is_none));
        !e.model.has_moves_in_flight() && e.editor().loaded() == Some(rel("Alpha/one.md"))
    });
    assert!(!closed.get(), "the open note never closed on undo");
    assert_eq!(e.model.router.selected.get(), Some(rel("Alpha/one.md")));
    assert!(read(&e.root, "Alpha/one.md").contains("несохранённое") && !e.root.join("Renamed").exists());
}

/// Switching the global engine away from «На Mac» unloads the local model at once (`ModelHost` test
/// hook: resident without weights); switching back loads nothing until the next local request.
fn engine_switch_unloads_local_model() {
    let host = kit_llm::ModelHost::new(kit_llm::HostConfig { idle_unload: None, watch_memory_pressure: false, ..kit_llm::HostConfig::default() });
    let e = Env::with_host(echo("ok"), Some(host.clone()));
    let spec = kit_llm::ModelSpec { id: catalog::SWIFT_DEFAULT_ID.to_owned(), dir: e.root.clone() };
    host.testing_mark_loaded(spec.clone());
    e.engines.select(AiEngine::Local);
    e.pump(0.3);
    assert_eq!(host.loaded(), Some(spec.clone()), "staying on «На Mac» keeps the model");
    e.engines.select(AiEngine::DeepSeek);
    e.until("unloaded on the switch", 5.0, |_| host.loaded().is_none());
    e.engines.select(AiEngine::Local);
    e.pump(0.3);
    assert!(host.loaded().is_none(), "switching back loads on the next use, not now");
    host.testing_mark_loaded(spec);
    e.engines.select(AiEngine::Glm);
    e.until("unloaded again", 5.0, |_| host.loaded().is_none());
}

/// Replay must also work in the offline dev build. It must not pretend a
/// migration happened or acknowledge patch notes the user has not read.
fn replay_whats_new() {
    let e = Env::new(echo("ok"));
    e.open_note("Alpha/one.md");
    let note = e.js_doc();
    e.model.open_settings(SettingsTab::Updates);
    e.pump(0.35);
    assert!(e.host.frame_of_text(t(Key::SettingsUpdateDisabled)).is_some());
    assert!(e.host.frame_of_text(t(Key::SettingsCheckNow)).is_none());
    Settings.set_whats_new_version(Some("1.1.0"));
    let out = std::env::var_os("SAGE_TOUR_FRAMES").map(PathBuf::from);
    let shot = |name: &str| {
        if let Some(dir) = &out {
            std::fs::create_dir_all(dir).unwrap();
            kit_ui::testing::capture_presentation(&e.host, 2.0).unwrap().write_png(&dir.join(format!("{name}.png"))).unwrap();
        }
    };
    shot("updates");
    for (i, key) in [Key::WnLater, Key::WnTryInChat].into_iter().enumerate() {
        e.click_id("replay-whats-new");
        e.until("tour opened", 2.0, |e| e.host.frame_of_text(t(Key::WnFastTitle)).is_some());
        assert!(e.host.frame_of_text(t(Key::WnMovedNoKey)).is_none());
        assert!(e.host.frame_of_text(t(Key::WnMoved)).is_none());
        assert!(e.model.whats_new.with(Option::is_none));
        if i == 0 && out.is_some() {
            e.pump(3.35);
            shot("tour");
        }
        e.pump(0.85);
        e.w.click_text(t(key));
        e.until("tour closed", 2.0, |e| !e.model.replaying_showcase.get());
        e.pump(0.30);
        assert_eq!(Settings.whats_new_version().as_deref(), Some("1.1.0"));
        assert_eq!(e.model.router.view.get(), if i == 0 { AppView::Settings } else { AppView::Chat });
        assert_eq!(e.js_doc(), note);
    }
}

/// Full window with the editor kept alive. Toggling one drawer must never
/// remount the other one, drop the chat draft or reload the editor.
fn history_and_tree_together() {
    let e = Env::new(echo("По итогам встречи согласовали **три изменения**.\n\n- Поиск заметок по дате.\n- История переписки.\n- Сохранение черновика."));
    e.open_note("Alpha/one.md");
    let note = e.js_doc();
    e.model.set_sidebar_width(200.0);
    e.w.live_resize([Size { width: 1198.0, height: 862.0 }], |_| {});
    e.model.ask_about(&rel("Alpha"));
    e.pump(0.20);
    e.chat().send_text("Что решили на встрече?".into());
    e.until("answer", 10.0, |e| !e.panel().borrow().is_running() && e.messages().len() >= 2);
    let panel = e.panel();
    let session = panel.borrow().session;
    panel.borrow().composer.value.set(ComposerValue::plain("Продолжим завтра"));
    panel.borrow().composer_focus.set(false);
    if panel.borrow().rail.open {
        panel.borrow_mut().toggle_rail();
    }
    let out = std::env::var_os("SAGE_SHELL_FRAMES").map(std::path::PathBuf::from);
    if let Some(dir) = &out { std::fs::create_dir_all(dir).unwrap(); }
    e.pump(0.45);
    let mut frames = Vec::new();
    for (name, history) in [("history-in", true), ("tree-out", false), ("tree-in", false), ("history-out", true)] {
        if history {
            panel.borrow_mut().toggle_rail();
        } else {
            e.model.toggle_sidebar();
        }
        e.host.render_now();
        let layers = kit_ui::testing::animated_layers(&e.host.ns_view());
        println!("shell {name}: {} animated layers", layers.len());
        assert!(layers.len() <= if history { 4 } else { 6 }, "per-row motion returned: {layers:?}");
        if out.is_some() {
            e.w.window().display();
            kit_ui::testing::display_layers(&e.host.ns_view());
            let offsets: Vec<_> = (0..=16).map(|i| i as f64 / 60.0).collect();
            let imgs = kit_ui::testing::capture_presentation_series(&e.host, 1.0, &offsets).expect("shell frames");
            frames.extend(imgs.into_iter().enumerate().map(|(i, img)| (format!("{name}-{i:02}"), img)));
        }
        e.pump(0.38);
        assert_eq!(panel.borrow().session, session);
        assert_eq!(panel.borrow().composer.value.get().text, "Продолжим завтра");
        assert_eq!(e.host.frame_of_id("rail").is_some(), name != "history-out");
        assert!(e.host.frame_of_id("rail-toggle").is_some());
        assert_eq!(e.js_doc(), note);
    }
    // At the minimum width a long chat title must never run through the
    // stationary engine switcher when the tree slides or is reversed.
    e.w.live_resize([Size { width: 920.0, height: 620.0 }], |_| {});
    panel.borrow_mut().title = "Какие задачи на ближайшую неделю у команды инженеров и что решили на предыдущем созвоне по запуску приложения?".repeat(2);
    e.host.render_now();
    e.pump(0.35);
    let engine = e.host.frame_of_id("engine-segmented").unwrap();
    for (name, wait) in [("long-out", 0.075), ("long-back", 0.35)] {
        e.model.toggle_sidebar();
        e.host.render_now();
        if out.is_some() {
            e.w.window().display();
            kit_ui::testing::display_layers(&e.host.ns_view());
            let offsets: Vec<_> = (0..=16).map(|i| i as f64 / 60.0).collect();
            let imgs = kit_ui::testing::capture_presentation_series(&e.host, 1.0, &offsets).expect("long title");
            frames.extend(imgs.into_iter().enumerate().map(|(i, img)| (format!("{name}-{i:02}"), img)));
        }
        e.pump(wait);
        assert_eq!(e.host.frame_of_id("engine-segmented").unwrap(), engine);
        assert!(e.host.frame_of_id("header-title").unwrap().max_x() <= engine.min_x());
    }
    assert_eq!(panel.borrow().composer.value.get().text, "Продолжим завтра");
    assert_eq!(e.js_doc(), note);
    if let Some(dir) = out {
        for (name, img) in frames {
            img.write_png(&dir.join(format!("{name}.png"))).unwrap();
        }
    }
}

fn main() {
    LazyLock::force(&SUITE);
    let mtm = MainThreadMarker::new().expect("harness = false (main thread)");
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let _ = sage_design::typography::SageFonts::register();
    kit_ui::testing::park::install();
    set_language(AppLanguage::Ru);
    let filter = std::env::args().nth(1).filter(|a| !a.starts_with('-'));
    let tests: Vec<(&str, fn())> = vec![
        ("history_and_tree_together", history_and_tree_together),
        ("replay_whats_new", replay_whats_new),
        ("engine_footer_switches_engine", engine_footer_switches_engine),
        ("sidebar_footer_below_titlebar", sidebar_footer_below_titlebar),
        ("voice_overlay_from_mic_sends", voice_overlay_from_mic_sends),
        ("qa_verbs_drive_editor_and_chat", qa_verbs_drive_editor_and_chat),
        ("folder_rename_keeps_note_and_chat_scope", folder_rename_keeps_note_and_chat_scope),
        ("editor_survives_settings", editor_survives_settings),
        ("settings_over_editor_cursor", settings_over_editor_cursor),
        ("ai_edit_of_open_note_reaches_editor", ai_edit_of_open_note_reaches_editor),
        ("agent_folder_rename_keeps_open_note", agent_folder_rename_keeps_open_note),
        ("engine_switch_unloads_local_model", engine_switch_unloads_local_model),
    ];
    let mut failed = Vec::new();
    for (name, f) in tests {
        if filter.as_deref().is_some_and(|x| !name.contains(x)) {
            continue;
        }
        let t0 = Instant::now();
        let ok = std::panic::catch_unwind(f).is_ok();
        println!("{} {name} ({:.1} s)", if ok { "ok  " } else { "FAIL" }, t0.elapsed().as_secs_f64());
        if !ok {
            failed.push(name);
        }
    }
    Secrets(&SECRETS).delete(DEEPSEEK_KEY_ACCOUNT);
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("sage-shell-wiring-secrets-{}", std::process::id())));
    clear_suite(SUITE.name(), kit_platform::prefs::standard());
    if !failed.is_empty() {
        eprintln!("failed: {failed:?}");
        std::process::exit(1);
    }
}

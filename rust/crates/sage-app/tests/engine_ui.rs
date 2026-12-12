// W10 SageEngines — offscreen interaction tests of `sage_app::ui::engine_switcher` (main thread,
// `harness = false`): never-shown windows parked off screen (never key, never activated), a scratch
// defaults suite + temp secret dir removed at the end, temp model dirs, a local Hugging Face mock (real
// honest download + SHA check) and the kit-cloud mock (key validation, GLM region). No network.
//
// Checks:
// * segmented «На Mac | DeepSeek | GLM»: one click switches and writes `sage.ai.engine`; an engine that is
//   not ready opens its link and never moves the selection; a switch while a turn runs applies to the
//   NEXT turn; the thumb animates (smooth 0.2 s) and settles; switch render < 8 ms;
// * model chip menu: models of the selected engine (✓), pick, «Думать дольше» (cloud only), «GLM: нужен
//   ключ · Подключить…», «Настройки ИИ…», click outside closes; open render < 8 ms;
// * sidebar footer (as the shell composes it, at the default 246 and minimum 200 pt): model +
//   «облако DeepSeek», engine menu switches / links and stays inside the sidebar; every engine × catalog
//   model (local, DeepSeek, GLM) in ru + en without truncation (long names wrap);
// * Settings › ИИ: tiles with live state, key flows (401 explained, GLM China detected, masked hint,
//   remove), model rows (honest monotonic progress, cancel, resume, install, select, SHA failure + retry,
//   Qwen3 8B DWQ from 1.x installed and kept, inline delete confirmation, «Ещё N моделей Qwen3»);
// * no truncated text in en/ru at the minimum window (920×620 → chat column / Settings column widths).

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write as _};
use std::net::TcpListener;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use kit_cloud::CloudProvider;
use kit_cloud::mock::{MockScript, MockServer};
use kit_platform::http::CancelToken;
use kit_platform::prefs::Defaults;
use kit_secrets::{SecretStore, SystemKeychain};
use kit_ui::guard::contained_panics;
use kit_ui::prelude::*;
use kit_ui::testing::{TestWindow, display_layers, running_animated_layers};
use sage_ai::engine::{AiEngine, EngineConfig, EngineResolver, EngineStore, ResolvedEngine};
use sage_ai::models::{Arch, ModelFile, ModelGroup, ModelSpec, ModelState, ModelsConfig, ModelsService, catalog};
use sage_app::ui::engine_switcher::{
    EngineLink, EngineUi, LlmAction, engine_footer, engine_segmented, engine_settings_section, llm_row, model_chip,
};
use sage_app::ui::settings::chrome::card;
use sage_app::ui::sidebar::{self, engine_footer_view};
use sage_core::keys;
use sage_core::localization::{AppLanguage, Key, set_language, tr};
use sage_core::secrets::{DEEPSEEK_KEY_ACCOUNT, GLM_KEY_ACCOUNT, Secrets};
use sage_core::test_support::{ScratchSuite, clear_suite, install_identity};
use sage_design::prelude::*;
use sha2::{Digest, Sha256};

/// Chat column of a 920-pt window with the default sidebar (= Settings' main column).
const COLUMN: f64 = 674.0;

static SUITE: LazyLock<ScratchSuite> = LazyLock::new(|| {
    install_identity();
    ScratchSuite::new("engine-ui")
});
static STORE: LazyLock<SecretStore> = LazyLock::new(|| {
    let id = install_identity();
    SecretStore::new(sage_core::secrets::config_for(id, secrets_dir()), SUITE.defaults(), Box::new(SystemKeychain))
});

fn secrets_dir() -> PathBuf {
    std::env::temp_dir().join(format!("sage-engine-ui-secrets-{}.noindex", std::process::id()))
}

fn d() -> &'static Defaults {
    SUITE.defaults()
}

// ── fixture models + Hugging Face mock ──────────────────────────────────────────────────────────

const REV: &str = "0123456789abcdef0123456789abcdef01234567";

fn bytes(seed: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect()
}
fn sha_hex(data: &[u8]) -> String {
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

static FILES: LazyLock<Vec<(&'static str, Vec<u8>)>> = LazyLock::new(|| {
    vec![
        ("config.json", br#"{"model_type":"qwen3_5"}"#.to_vec()),
        ("model.safetensors", bytes(1, 4 * 1024 * 1024 + 321)),
        ("tokenizer.json", bytes(3, 300 * 1024)),
    ]
});
const LFS: [bool; 3] = [false, true, true];
static SHAS: LazyLock<Vec<String>> = LazyLock::new(|| FILES.iter().map(|(_, d)| sha_hex(d)).collect());
const ZERO_SHA: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn manifest(bad: bool) -> Vec<ModelFile> {
    FILES
        .iter()
        .zip(SHAS.iter())
        .enumerate()
        .map(|(i, ((name, data), sha))| ModelFile {
            name,
            size: data.len() as u64,
            sha256: LFS[i].then_some(if bad && i == 1 { ZERO_SHA } else { sha.as_str() }),
        })
        .collect()
}
static GOOD_FILES: LazyLock<Vec<ModelFile>> = LazyLock::new(|| manifest(false));
static BAD_FILES: LazyLock<Vec<ModelFile>> = LazyLock::new(|| manifest(true));

fn fixture(id: &'static str, name: &'static str, files: &'static [ModelFile], ram: u8, group: ModelGroup) -> ModelSpec {
    ModelSpec {
        id,
        name,
        repo: if id == "fx-4b" { "sage-tests/fx-4b" } else { "sage-tests/fx-9b" },
        revision: Some(REV),
        size_bytes: files.iter().map(|f| f.size).sum(),
        ram_gb: ram,
        group,
        arch: Arch::Qwen35,
        context_tokens: 4096,
        files,
        desc_key: if id == "fx-4b" { "models.qwen35Desc" } else { "models.qwen35LargeDesc" },
    }
}

/// Two downloadable fixtures (good / wrong pinned SHA) + the owner's 1.x Qwen3 8B DWQ and Qwen3 8B.
static CATALOG: LazyLock<[ModelSpec; 4]> = LazyLock::new(|| {
    [
        fixture("fx-9b", "Fixture 9B", BAD_FILES.as_slice(), 16, ModelGroup::NewGen),
        fixture("fx-4b", "Fixture 4B", GOOD_FILES.as_slice(), 8, ModelGroup::Recommended),
        *catalog::spec("qwen3-8b-dwq").unwrap(),
        *catalog::spec("qwen3-8b").unwrap(),
    ]
});

/// Minimal Hub: listing (true sizes + SHA-256) and bodies in 64 KB chunks, `delay` apart.
fn start_hub(delay: Duration) -> String {
    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    for spec in CATALOG.iter().filter(|s| s.repo.starts_with("sage-tests/")) {
        let siblings: Vec<serde_json::Value> = FILES
            .iter()
            .enumerate()
            .map(|(i, (name, data))| {
                let mut v = serde_json::json!({"rfilename": name, "size": data.len()});
                if LFS[i] {
                    v["lfs"] = serde_json::json!({"sha256": sha_hex(data), "size": data.len()});
                }
                v
            })
            .collect();
        let listing = serde_json::json!({"id": spec.repo, "sha": REV, "siblings": siblings});
        routes.insert(format!("/api/models/{}/revision/{REV}?blobs=true", spec.repo), listing.to_string().into_bytes());
        for (name, data) in FILES.iter() {
            routes.insert(format!("/{}/resolve/{REV}/{name}", spec.repo), data.clone());
        }
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes = Arc::new(routes);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let routes = routes.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    return;
                }
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let mut s = stream;
                match routes.get(&path) {
                    Some(body) => {
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        for chunk in body.chunks(64 * 1024) {
                            if s.write_all(chunk).and_then(|_| s.flush()).is_err() {
                                return;
                            }
                            if !path.starts_with("/api/") {
                                std::thread::sleep(delay);
                            }
                        }
                    }
                    None => {
                        let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found");
                    }
                }
            });
        }
    });
    base
}

// ── environment ─────────────────────────────────────────────────────────────────────────────────

struct Env {
    root: PathBuf,
    store: EngineStore,
    ui: EngineUi,
    links: Rc<RefCell<Vec<EngineLink>>>,
    _mock: MockServer,
}

fn reset_suite() {
    let s = Secrets(&STORE);
    s.delete(DEEPSEEK_KEY_ACCOUNT);
    s.delete(GLM_KEY_ACCOUNT);
    clear_suite(SUITE.name(), SUITE.defaults());
}

fn env(tag: &str, hub: &str) -> Env {
    env_in(tag, hub, CATALOG.as_slice())
}

fn env_in(tag: &str, hub: &str, catalog: &'static [ModelSpec]) -> Env {
    reset_suite();
    let root = std::env::temp_dir().join(format!("sage-engine-ui-{tag}-{}.noindex", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mock = MockServer::start(MockScript::default()).unwrap();
    let models = ModelsService::new(ModelsConfig { root: root.join("models"), endpoint: hub.to_owned(), catalog });
    let store = EngineStore::new(EngineConfig { defaults: d(), secrets: Secrets(&STORE), client: mock.client(), models });
    let links: Rc<RefCell<Vec<EngineLink>>> = Rc::new(RefCell::new(Vec::new()));
    let l = links.clone();
    let ui = EngineUi::new(store.clone(), Rc::new(move |x| l.borrow_mut().push(x)));
    Env { root, store, ui, links, _mock: mock }
}

impl Env {
    /// A Swift 1.x HubApi snapshot (config + weights): installed by the 1.x parity rule.
    fn install_1x(&self, id: &str) -> PathBuf {
        let dir = kit_llm::hub::model_dir(&self.root.join("models"), catalog::spec(id).unwrap().repo);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        std::fs::write(dir.join("model.safetensors"), "1x weights").unwrap();
        self.store.models().refresh();
        dir
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn window(host: &Host, size: Size) -> TestWindow {
    let win = TestWindow::new(host, size);
    win.window().setFrameOrigin(objc2_foundation::NSPoint::new(-30000.0, -30000.0));
    win.window().orderBack(None);
    win
}

fn pump_until(win: &TestWindow, secs: f64, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    while Instant::now() < end {
        if f() {
            return true;
        }
        win.pump(0.02);
    }
    f()
}

fn ru(k: Key) -> String {
    tr(AppLanguage::Ru, k).to_owned()
}

fn has(host: &Host, s: &str) -> bool {
    host.texts().iter().any(|(x, _)| x == s)
}

/// `EngineStore::set_key` on a worker (kit-platform HTTP never runs on the main thread).
fn set_key(store: &EngineStore, p: CloudProvider, key: &'static str) {
    let s = store.clone();
    std::thread::spawn(move || s.set_key(p, key, &CancelToken::new())).join().unwrap().expect("mock accepts the key");
}

/// `EngineResolver::resolve` on a worker (what the agent does at turn start).
fn resolve(store: &EngineStore) -> Result<ResolvedEngine, sage_ai::AgentError> {
    let s = store.clone();
    std::thread::spawn(move || s.resolve(&CancelToken::new())).join().unwrap()
}

fn center(r: Rect) -> Point {
    Point::new(r.mid_x(), r.mid_y())
}

/// Frame of `text` inside the view with explicit id `id`.
fn text_in(host: &Host, id: impl std::hash::Hash, text: &str) -> Option<Rect> {
    let area = host.frame_of_id(id)?;
    host.frames_of_text(text).into_iter().find(|r| area.contains(center(*r)))
}

struct Checks {
    failures: Vec<String>,
}

impl Checks {
    fn check(&mut self, name: impl Into<String>, ok: bool) {
        let name = name.into();
        println!("{} {name}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            self.failures.push(name);
        }
    }
}

/// Renders once with stats on; returns the worst render.
fn timed(win: &TestWindow, f: impl FnOnce()) -> Duration {
    kit_ui::host::record_render_stats(true);
    let _ = kit_ui::host::take_render_stats();
    f();
    win.pump(0.03);
    let stats = kit_ui::host::take_render_stats();
    kit_ui::host::record_render_stats(false);
    stats.iter().map(|s| s.total).max().unwrap_or_default()
}

/// Presentation capture of `host` → `$ENGINE_UI_OUT/<name>.png` (default: `<tmp>/sage-engine-ui`), for the
/// side-by-side review against the approved mockups.
fn shot(host: &Host, name: &str) {
    let dir = std::env::var_os("ENGINE_UI_OUT").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sage-engine-ui"));
    std::fs::create_dir_all(&dir).unwrap();
    match kit_ui::testing::capture_presentation(host, 2.0) {
        Ok(img) => img.write_png(&dir.join(format!("{name}.png"))).unwrap(),
        Err(e) => println!("     capture {name} failed: {e}"),
    }
}

fn no_truncation(c: &mut Checks, host: &Host, win: &TestWindow, tag: &str) {
    for lang in [AppLanguage::Ru, AppLanguage::En] {
        set_language(lang);
        invalidate();
        win.pump(0.05);
        let cut = host.truncated_texts();
        c.check(format!("{tag} {lang:?}: no truncated text {cut:?}"), cut.is_empty());
    }
    set_language(AppLanguage::Ru);
    invalidate();
    win.pump(0.05);
}

// ── chat header: segmented + model chip ─────────────────────────────────────────────────────────

/// Sample the presentation layers before any PNG I/O. Use the actual header's
/// dimensions, icon, accent and system labels, with all three engines enabled.
fn segment_frames() {
    let saved = palette();
    let out = std::env::var_os("SAGE_SEG_FRAMES").map(PathBuf::from);
    if let Some(dir) = &out {
        std::fs::create_dir_all(dir).unwrap();
    }
    for (scheme, p, theme) in [
        (ColorScheme::Dark, ThemePalette::dark(AccentPreset::PURPLE), "dark"),
        (ColorScheme::Light, ThemePalette::light(AccentPreset::PURPLE), "light"),
    ] {
        set_palette(p);
        let selected = State::new(0);
        let binding = selected.binding();
        let host = Host::new(move || {
            sage_segmented(
                vec![
                    SegmentItem::new(0, "На Mac").icon(|fg| spark_mark(12.0, fg)),
                    SegmentItem::new(1, "DeepSeek"),
                    SegmentItem::new(2, "GLM"),
                ],
                binding.clone(),
                true,
            )
            .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY))
            .background(palette().bg)
        });
        host.set_color_scheme(Some(scheme));
        let win = window(&host, Size::new(272.0, 48.0));
        win.pump(0.08);
        let offsets: Vec<_> = (0..=26).map(|i| i as f64 / 120.0).collect();
        let switch = |to| {
            assert!(win.click_text(if to == 2 { "GLM" } else { "На Mac" }));
            win.pump(0.002);
            assert_eq!(selected.get(), to);
        };
        let mut frames = Vec::new();
        let mut capture = |name: &'static str| {
            let labels = ["На Mac", "DeepSeek", "GLM"].map(|s| {
                let frames = host.frames_of_text(s);
                assert_eq!(frames.len(), 1, "duplicate {s}");
                frames[0]
            });
            win.window().display();
            display_layers(&host.ns_view());
            let images = kit_ui::testing::capture_presentation_series(&host, 2.0, &offsets).expect("live segment frames");
            frames.push((name, labels, images));
        };
        switch(2);
        capture("right");
        win.pump(0.27);
        switch(0);
        capture("left");
        win.pump(0.27);
        switch(2);
        win.pump(0.076);
        switch(0);
        capture("reverse");
        win.pump(0.27);
        for (name, labels, images) in frames {
            let mut minima = [usize::MAX; 3];
            let mut positions = Vec::new();
            for (i, image) in images.iter().enumerate() {
                let edge = (0..image.width).find(|&x| {
                    let [r, g, b, _] = image.pixel(x, image.height / 2 - 17);
                    b.saturating_sub(g) > 42 && r.saturating_sub(g) > 24
                }).expect("missing accent thumb");
                positions.push(edge);
                if let Some(dir) = &out {
                    image.write_png(&dir.join(format!("{theme}-{name}-{i:02}.png"))).unwrap();
                }
                // Compare every glyph column with its own local background just
                // above the cap height. A moving highlight can split a word.
                for (idx, r) in labels.iter().enumerate() {
                    let cy = (2.0 * r.origin.y + r.size.height).round() as u32;
                    let lightness = |x, y| {
                        let [r, g, b, _] = image.pixel(x, y);
                        (r as i32 * 2 + g as i32 * 7 + b as i32) / 10
                    };
                    let start = (r.origin.x * 2.0).round() as u32;
                    let end = start + (r.size.width * 2.0).round() as u32;
                    let count = (start..end).filter(|&x| {
                        let bg = lightness(x, cy - 17);
                        (cy - 12..cy + 12).any(|y| (lightness(x, y) - bg).abs() >= 62)
                    }).count();
                    minima[idx] = minima[idx].min(count);
                }
            }
            println!("segments {theme} {name} visible columns ≥ {minima:?}, positions {positions:?}");
            assert!(minima[0] >= 60 && minima[1] >= 86 && minima[2] >= 36, "{theme} {name} label lost contrast");
            let right = name == "right";
            let displacement = if name == "reverse" { 32 } else { 260 };
            assert!(positions[0].abs_diff(*positions.last().unwrap()) >= displacement, "{theme} {name} thumb jumped");
            assert!(positions.windows(2).all(|p| if right { p[0] <= p[1] + 1 } else { p[0] + 1 >= p[1] }));
            assert!(positions[24..].iter().all(|&x| x == positions[24]), "thumb still moving after 200 ms");
        }
    }
    set_palette(saved);
}

fn header_flow(c: &mut Checks, hub: &str) {
    let e = env("header", hub);
    set_language(AppLanguage::Ru);
    let open = State::new(false);
    let (ui, o) = (e.ui.clone(), open.clone());
    let host = Host::new(move || {
        HStack::new(views![Spacer::min_length(8.0), engine_segmented(&ui).id("seg"), model_chip(&ui, o.binding()).id("chip")])
            .spacing(8.0)
            .alignment(VAlign::Center)
            .padding_edges(Edges::TRAILING, 50.0)
            .frame(FrameSpec::new().height(44.0))
            .frame(FrameSpec::new().max_width(f64::INFINITY))
            .z_index(2.0)
            .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP))
            .background(palette().bg)
    });
    host.set_color_scheme(Some(ColorScheme::Dark));
    let win = window(&host, Size::new(COLUMN, 420.0));
    win.pump(0.1);

    // Nothing ready: a click on GLM opens «Подключить…», selection and `sage.ai.engine` untouched.
    win.click(center(text_in(&host, "seg", "GLM").expect("GLM segment")));
    win.pump(0.05);
    c.check("segmented: GLM without key → ConnectKey(GLM) link", e.links.borrow().last() == Some(&EngineLink::ConnectKey(CloudProvider::Glm)));
    c.check("segmented: not-ready click never writes sage.ai.engine", d().string(keys::AI_ENGINE).is_none());
    c.check("chip: local model missing → «Скачать…»", has(&host, &ru(Key::EngineDownload)));

    // The owner's 1.x model + a DeepSeek key (validated by the mock; saving selects DeepSeek).
    let dwq = e.install_1x("qwen3-8b-dwq");
    d().set_string(keys::MODEL_LLM, "qwen3-8b-dwq");
    set_key(&e.store, CloudProvider::DeepSeek, "sk-good-key-12345");
    let shown = pump_until(&win, 3.0, || has(&host, "deepseek-flash"));
    c.check("chip: DeepSeek auto model «deepseek-flash» after the key", shown);

    // A turn resolved before the switch keeps its engine; the next one uses the new choice.
    let running = resolve(&e.store).expect("deepseek resolves");
    c.check("resolve: DeepSeek before the switch", matches!(&running, ResolvedEngine::Cloud { model, .. } if model == "deepseek-flash"));
    let local = text_in(&host, "seg", "На Mac").expect("На Mac segment");
    let mut first = Duration::ZERO;
    let worst = timed(&win, || {
        let t0 = Instant::now();
        win.click(center(local));
        first = t0.elapsed();
    });
    c.check(format!("segmented: switch click+render < 8 ms ({:.2} ms, worst render {:.2} ms)", first.as_secs_f64() * 1e3, worst.as_secs_f64() * 1e3), first < Duration::from_millis(8) && worst < Duration::from_millis(8));
    c.check("segmented: one click writes sage.ai.engine = local", d().string(keys::AI_ENGINE).as_deref() == Some("local"));
    let view = host.ns_view();
    display_layers(&view);
    let moving = running_animated_layers(&view);
    c.check(format!("segmented: thumb animates right after the click ({} layers)", moving.len()), !moving.is_empty());
    win.pump(0.12);
    display_layers(&view);
    c.check("segmented: still animating at 0.12 s (smooth 0.2 s)", !running_animated_layers(&view).is_empty());
    win.pump(0.25);
    display_layers(&view);
    let left = running_animated_layers(&view);
    c.check(format!("segmented: settled by 0.37 s ({left:?})"), left.is_empty());
    c.check("switch applies to the next turn: the running turn keeps DeepSeek", matches!(running, ResolvedEngine::Cloud { .. }));
    let next = resolve(&e.store);
    c.check("switch applies to the next turn: next resolve = local DWQ", matches!(&next, Ok(ResolvedEngine::Local { spec, .. }) if spec.id == "qwen3-8b-dwq"));
    c.check("chip: local model name", has(&host, "Qwen3 8B DWQ"));

    // Local menu: installed models, no «Думать дольше», links for the cloud engines that are not ready.
    win.click(center(host.frame_of_id("chip").unwrap()));
    win.pump(0.05);
    c.check("chip menu (local): «Модель на Mac» + DWQ row, no «Думать дольше»", host.frame_of_id("model-menu").is_some() && has(&host, "Qwen3 8B DWQ") && !has(&host, &ru(Key::EngineThinkLonger)));
    c.check("chip menu (local): «GLM: нужен ключ» link", has(&host, "GLM: нужен ключ"));
    win.click(Point::new(30.0, 380.0));
    win.pump(0.05);
    c.check("chip menu: click outside closes", !open.get() && host.frame_of_id("model-menu").is_none());

    // Back to DeepSeek by one click; the cloud menu.
    win.click(center(text_in(&host, "seg", "DeepSeek").unwrap()));
    win.pump(0.4);
    c.check("segmented: DeepSeek selected", e.store.snapshot().selected == AiEngine::DeepSeek);
    let chip = host.frame_of_id("chip").unwrap();
    let open_ms = timed(&win, || win.click(center(chip)));
    c.check(format!("chip menu: open render < 8 ms ({:.2} ms)", open_ms.as_secs_f64() * 1e3), open.get() && open_ms < Duration::from_millis(8));
    c.check(
        "chip menu (cloud): caption, both models, «Думать дольше», GLM link, «Настройки ИИ…»",
        has(&host, "deepseek-v4-pro")
            && host.texts().iter().any(|(x, _)| x.to_lowercase() == "модель deepseek")
            && has(&host, &ru(Key::EngineThinkLonger))
            && has(&host, "GLM: нужен ключ")
            && has(&host, &ru(Key::EngineConnect))
            && has(&host, &ru(Key::EngineAiSettings)),
    );
    c.check("chip menu: auto pick subtitle «Быстрая · по умолчанию»", has(&host, "Быстрая · по умолчанию"));
    shot(&host, "header-menu-dark");
    no_truncation(c, &host, &win, "header + cloud menu");
    win.click(center(text_in(&host, "model-menu", "deepseek-v4-pro").unwrap()));
    win.pump(0.05);
    c.check("chip menu: pick stores sage.deepseek.model and closes", d().string(keys::DEEPSEEK_MODEL).as_deref() == Some("deepseek-v4-pro") && !open.get());
    c.check("chip: shows the picked model", has(&host, "deepseek-v4-pro"));
    win.click(center(host.frame_of_id("chip").unwrap()));
    win.pump(0.05);
    win.click(center(text_in(&host, "model-menu", &ru(Key::EngineThinkLonger)).unwrap()));
    win.pump(0.05);
    c.check("chip menu: «Думать дольше» toggles on (menu stays open)", e.store.snapshot().think_longer && open.get());
    win.click(center(text_in(&host, "model-menu", &ru(Key::EngineConnect)).unwrap()));
    win.pump(0.05);
    c.check("chip menu: «Подключить…» → ConnectKey(GLM), menu closed", e.links.borrow().last() == Some(&EngineLink::ConnectKey(CloudProvider::Glm)) && !open.get());
    win.click(center(host.frame_of_id("chip").unwrap()));
    win.pump(0.05);
    win.click(center(text_in(&host, "model-menu", &ru(Key::EngineAiSettings)).unwrap()));
    win.pump(0.05);
    c.check("chip menu: «Настройки ИИ…» → AllModels", e.links.borrow().last() == Some(&EngineLink::AllModels));

    // Removing the key of the selected provider: «Подключить…», never another engine.
    e.store.remove_key(CloudProvider::DeepSeek);
    pump_until(&win, 2.0, || has(&host, &ru(Key::EngineConnect)));
    c.check("selected cloud without key: chip «Подключить…», selection kept", has(&host, &ru(Key::EngineConnect)) && e.store.snapshot().selected == AiEngine::DeepSeek);
    no_truncation(c, &host, &win, "header (needs key)");
    c.check("1.x DWQ files untouched", dwq.join("model.safetensors").exists());
}

// ── sidebar footer ──────────────────────────────────────────────────────────────────────────────

/// Default and minimum sidebar widths (`sage.sidebarWidth` default; `ResizeHandle` clamp).
const SIDEBAR_WIDTHS: [f64; 2] = [246.0, 200.0];

/// The sidebar footer as the shell builds it (`engine_footer_view`: line + gear) in a `width`-pt
/// sidebar at the bottom of a 246-pt window.
fn footer_host(ui: &EngineUi, open: &State<bool>, width: &State<f64>) -> Host {
    let (ui, o, w) = (ui.clone(), open.clone(), width.clone());
    Host::new(move || {
        let p = palette();
        VStack::new(views![Spacer::new(), engine_footer_view(&p, engine_footer(&ui, o.binding()), || {})])
            .frame(FrameSpec::new().width(w.get()).max_height(f64::INFINITY))
            .background(p.bg1)
            .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::LEADING))
    })
}

/// Problems of the footer at `width` in the current language: truncated texts, `first` not shown in
/// full, text running under ⇅ / the gear. Also returns whether `first` wraps.
fn footer_problems(host: &Host, width: f64, first: &str) -> (Vec<String>, bool) {
    let mut out: Vec<String> = host.truncated_texts().into_iter().map(|(s, _)| format!("truncated «{s}»")).collect();
    let line = host.frame_of_id("engine-footer").unwrap_or_default();
    let line_end = width - sidebar::FOOTER_PAD_X - sidebar::FOOTER_GEAR - sidebar::ENGINE_FOOTER_GAP;
    if line.max_x() > line_end + 0.5 {
        out.push(format!("line ends at {:.1} > {line_end:.1} (under the gear)", line.max_x()));
    }
    for (s, r) in host.texts() {
        if line.contains(center(r)) && r.max_x() > line.max_x() - 20.0 + 0.5 {
            out.push(format!("«{s}» ends at {:.1}, under ⇅", r.max_x()));
        }
    }
    let frame = host.frame_of_text(first);
    if frame.is_none() {
        out.push(format!("«{first}» not shown"));
    }
    (out, frame.is_some_and(|r| r.height() > 22.0))
}

fn footer_flow(c: &mut Checks, hub: &str) {
    let e = env("footer", hub);
    set_language(AppLanguage::Ru);
    e.install_1x("qwen3-8b-dwq");
    d().set_string(keys::MODEL_LLM, "qwen3-8b-dwq");
    set_key(&e.store, CloudProvider::DeepSeek, "sk-good-key-12345");
    let (open, width) = (State::new(false), State::new(SIDEBAR_WIDTHS[0]));
    let host = footer_host(&e.ui, &open, &width);
    host.set_color_scheme(Some(ColorScheme::Light));
    let win = window(&host, Size::new(SIDEBAR_WIDTHS[0], 420.0));
    pump_until(&win, 2.0, || has(&host, "deepseek-flash"));
    c.check("footer: model + «облако DeepSeek»", has(&host, "deepseek-flash") && has(&host, "облако DeepSeek"));
    no_truncation(c, &host, &win, "footer");
    for w in SIDEBAR_WIDTHS {
        width.set(w);
        open.set(true);
        win.pump(0.05);
        c.check(
            format!("footer menu at {w}: three engines + «Настройки ИИ…»"),
            host.frame_of_id("engine-menu").is_some() && has(&host, "На Mac") && has(&host, "GLM") && has(&host, &ru(Key::EngineAiSettings)),
        );
        shot(&host, &format!("footer-menu-light-{w}"));
        let m = host.frame_of_id("engine-menu").unwrap_or_default();
        c.check(format!("footer menu: inside the {w}-pt sidebar's 8-pt insets ({m:?})"), m.min_x() >= 7.5 && m.max_x() <= w - 7.5 && m.min_y() >= 0.0);
        no_truncation(c, &host, &win, &format!("footer menu at {w}"));
        open.set(false);
        win.pump(0.05);
    }
    width.set(SIDEBAR_WIDTHS[1]);
    win.pump(0.05);
    win.click(center(host.frame_of_id("engine-footer").unwrap()));
    win.pump(0.05);
    win.click(center(text_in(&host, "engine-menu", "GLM").unwrap()));
    win.pump(0.05);
    c.check("footer menu: GLM without key → link, selection kept", e.links.borrow().last() == Some(&EngineLink::ConnectKey(CloudProvider::Glm)) && e.store.snapshot().selected == AiEngine::DeepSeek);
    win.click(center(host.frame_of_id("engine-footer").unwrap()));
    win.pump(0.05);
    win.click(center(text_in(&host, "engine-menu", "На Mac").unwrap()));
    win.pump(0.05);
    c.check("footer menu: «На Mac» switches (sage.ai.engine = local)", d().string(keys::AI_ENGINE).as_deref() == Some("local"));
    c.check("footer: «Qwen3 8B DWQ · работает локально»", has(&host, "Qwen3 8B DWQ") && has(&host, &ru(Key::AppLocalRunning)));
}

/// Every engine × catalog model (local new + previous generation, not downloaded / installed;
/// DeepSeek and GLM without a key and with each model id) in ru and en at the default and minimum
/// sidebar widths: nothing truncated, nothing under ⇅ or the gear. Long names wrap; the ones that do
/// are printed. `ENGINE_UI_OUT` gets ru dark + light captures of the longest cases.
fn footer_fits(c: &mut Checks, hub: &str) {
    let e = env_in("footer-fit", hub, catalog::all());
    set_key(&e.store, CloudProvider::DeepSeek, "sk-good-key-12345");
    set_key(&e.store, CloudProvider::Glm, "glm-good-key-12345");
    let (open, width) = (State::new(false), State::new(SIDEBAR_WIDTHS[0]));
    let host = footer_host(&e.ui, &open, &width);
    host.set_color_scheme(Some(ColorScheme::Dark));
    let win = window(&host, Size::new(SIDEBAR_WIDTHS[0], 160.0));
    let deepseek = ["deepseek-v4-flash", "deepseek-v4-pro", "deepseek-v4-flash-thinking", "deepseek-chat", "deepseek-reasoner", "deepseek-flash"];
    let glm: Vec<&str> = kit_cloud::GLM_PREFERRED.iter().copied().chain(["glm-4.5", "glm-4.5-air"]).collect();
    let mut failures: Vec<String> = Vec::new();
    let mut wrapped: Vec<String> = Vec::new();
    let mut cases = 0;
    let mut run = |label: &str, first: &str| {
        for w in SIDEBAR_WIDTHS {
            width.set(w);
            for lang in [AppLanguage::Ru, AppLanguage::En] {
                set_language(lang);
                invalidate();
                win.pump(0.02);
                let (problems, wraps) = footer_problems(&host, w, first);
                cases += 1;
                failures.extend(problems.into_iter().map(|p| format!("{label} at {w} {lang:?}: {p}")));
                if wraps && lang == AppLanguage::Ru {
                    wrapped.push(format!("{first} @{w}"));
                }
            }
        }
    };
    // Local: every catalog model, not downloaded, then installed (1.x snapshot layout).
    e.store.select(AiEngine::Local);
    for installed in [false, true] {
        for spec in catalog::all() {
            if installed {
                e.install_1x(spec.id);
            }
            e.store.set_local_model(spec.id);
            run(&format!("local {} (installed {installed})", spec.id), spec.name);
        }
    }
    // Cloud: without a key («DeepSeek · нужен ключ»), then every model id.
    for (p, models) in [(CloudProvider::DeepSeek, deepseek.to_vec()), (CloudProvider::Glm, glm)] {
        let engine = if p == CloudProvider::DeepSeek { AiEngine::DeepSeek } else { AiEngine::Glm };
        e.store.select(engine);
        for m in models {
            e.store.set_cloud_model(p, m);
            run(&format!("{} {m}", p.display_name()), m);
        }
        e.store.remove_key(p);
        run(&format!("{} without a key", p.display_name()), p.display_name());
    }
    set_language(AppLanguage::Ru);
    println!("     footer: {cases} engine × model × width × language cases; wraps (ru): {wrapped:?}");
    c.check(format!("footer fits every engine × model at 246 / 200 pt, ru + en: {failures:?}"), failures.is_empty());

    // Owner review: the longest local and cloud names, ru, dark + light (the live QA screens' purple
    // accent), both widths.
    set_key(&e.store, CloudProvider::DeepSeek, "sk-good-key-12345");
    for (engine, tag) in [(AiEngine::Local, "gigachat"), (AiEngine::DeepSeek, "deepseek")] {
        e.store.select(engine);
        e.store.set_local_model("gigachat3.1-10b-a1.8b");
        e.store.set_cloud_model(CloudProvider::DeepSeek, "deepseek-v4-flash");
        for w in SIDEBAR_WIDTHS {
            width.set(w);
            for (dark, s) in [(true, "dark"), (false, "light")] {
                let theme = sage_core::theme::ThemeState { accent: sage_core::theme::AccentPreset::PURPLE, ..Default::default() };
                SageTheme::apply(&theme, dark);
                host.set_color_scheme(Some(if dark { ColorScheme::Dark } else { ColorScheme::Light }));
                invalidate();
                win.pump(0.05);
                shot(&host, &format!("footer-{tag}-{w}-ru-{s}"));
            }
        }
    }
    SageTheme::apply(&sage_core::theme::ThemeState::default(), true);
}

// ── Settings › ИИ ───────────────────────────────────────────────────────────────────────────────

fn settings_flow(c: &mut Checks, hub: &str) {
    let e = env("settings", hub);
    set_language(AppLanguage::Ru);
    let dwq = e.install_1x("qwen3-8b-dwq");
    d().set_bool(keys::ONBOARDED, true);
    d().set_string(keys::MODEL_LLM, "qwen3-8b-dwq");
    set_key(&e.store, CloudProvider::DeepSeek, "sk-good-key-12345");
    let ui = e.ui.clone();
    let host = Host::new(move || {
        let cards: Vec<View> = engine_settings_section(&ui).into_iter().map(card).collect();
        VStack::new(cards)
            .spacing(16.0)
            .padding_insets(EdgeInsets { top: 20.0, leading: 24.0, bottom: 32.0, trailing: 24.0 })
            .frame(FrameSpec::new().max_width(f64::INFINITY).max_height(f64::INFINITY).alignment(Alignment::TOP))
            .background(palette().bg)
    });
    host.set_color_scheme(Some(ColorScheme::Dark));
    let win = window(&host, Size::new(COLUMN, 1500.0));
    pump_until(&win, 2.0, || has(&host, "deepseek-flash"));
    c.check("tiles: title + three engines", has(&host, &ru(Key::SettingsEngineTitle)) && host.frame_of_id(("engine-tile", "glm")).is_some());
    c.check("tiles: DeepSeek live state = its model, GLM «Нет ключа»", text_in(&host, ("engine-tile", "deepseek"), "deepseek-flash").is_some() && text_in(&host, ("engine-tile", "glm"), "Нет ключа").is_some());
    c.check("note: DeepSeek privacy line", has(&host, "Заметки, нужные для ответа, отправляются в DeepSeek"));
    c.check("models: new generation, recommended first with badge", {
        let a = host.frame_of_text("Fixture 4B").unwrap_or_default();
        let b = host.frame_of_text("Fixture 9B").unwrap_or_default();
        a.min_y() < b.min_y() && has(&host, &ru(Key::ModelsRecommended))
    });
    c.check("models: Qwen3 8B DWQ (1.x) installed + selected under «Прошлое поколение»", text_in(&host, ("llm", "qwen3-8b-dwq"), &ru(Key::SettingsSelected)).is_some());
    c.check("models: «Ещё 1 модель Qwen3»", has(&host, "Ещё 1 модель Qwen3"));
    no_truncation(c, &host, &win, "settings ai");
    shot(&host, "settings-ai-dark");

    // Tiles: GLM selected without a key → «Нужен ключ», note names GLM.
    let t = timed(&win, || win.click(center(host.frame_of_id(("engine-tile", "glm")).unwrap())));
    c.check(format!("tiles: click selects GLM ({:.2} ms render)", t.as_secs_f64() * 1e3), d().string(keys::AI_ENGINE).as_deref() == Some("glm") && t < Duration::from_millis(8));
    c.check("tiles: GLM «Нужен ключ» + GLM note", text_in(&host, ("engine-tile", "glm"), "Нужен ключ").is_some() && has(&host, "Заметки, нужные для ответа, отправляются в GLM"));

    // GLM key: 401 explained, nothing stored; a BigModel key → China region, masked hint.
    let ph = host.frame_of_text(&ru(Key::SettingsEngineKeyPlaceholderGlm)).expect("GLM key field");
    let field = center(ph);
    c.check("glm: key field focusable", win.driver().focus_text_field_at(field));
    win.type_text("bad-key");
    win.pump(0.05);
    win.click(center(text_in(&host, ("cloud", "GLM"), &ru(Key::SettingsDeepseekCheck)).unwrap()));
    let rejected = pump_until(&win, 5.0, || has(&host, "Ключ не подошёл: сервер ответил 401"));
    c.check("glm: rejected key explained «…сервер ответил 401»", rejected);
    shot(&host, "settings-ai-key-invalid");
    c.check("glm: rejected key not stored", Secrets(&STORE).non_empty(GLM_KEY_ACCOUNT).is_none());
    win.driver().focus_text_field_at(field);
    win.driver().key(kit_ui::events::Key::End, Modifiers::NONE);
    for _ in 0.."bad-key".len() {
        win.driver().key(kit_ui::events::Key::Delete, Modifiers::NONE);
    }
    win.type_text("cn-bigmodel-key-4242");
    win.pump(0.05);
    win.click(center(text_in(&host, ("cloud", "GLM"), &ru(Key::SettingsDeepseekCheck)).unwrap()));
    let ok = pump_until(&win, 5.0, || text_in(&host, ("cloud", "GLM"), &ru(Key::SettingsEngineKeyActive)).is_some());
    c.check("glm: key active", ok);
    c.check("glm: region detected «BigModel · Китай» + masked «cn-••••••••4242»", has(&host, &ru(Key::SettingsEngineRegionChina)) && has(&host, "cn-••••••••4242"));
    c.check("glm: tile ready", text_in(&host, ("engine-tile", "glm"), "Нужен ключ").is_none());
    no_truncation(c, &host, &win, "settings ai (keys)");

    // Remove the DeepSeek key.
    win.click(center(text_in(&host, ("cloud", "DeepSeek"), &ru(Key::SettingsEngineRemoveKey)).unwrap()));
    win.pump(0.1);
    c.check("deepseek: removed → «Нет ключа», secret gone", text_in(&host, ("cloud", "DeepSeek"), "Нет ключа").is_some() && Secrets(&STORE).non_empty(DEEPSEEK_KEY_ACCOUNT).is_none());

    // Download with honest progress, cancel, resume, install, select.
    win.click(center(text_in(&host, ("llm", "fx-4b"), &ru(Key::SettingsDownload)).unwrap()));
    let mut pcts: Vec<i64> = Vec::new();
    let mut statuses = 0;
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end && pcts.last().copied().unwrap_or(0) < 30 {
        win.pump(0.03);
        if let Some(area) = host.frame_of_id(("llm", "fx-4b")) {
            for (s, r) in host.texts() {
                if area.contains(center(r)) {
                    if let Some(n) = s.strip_suffix(" %").and_then(|n| n.parse::<i64>().ok()) {
                        pcts.push(n);
                    }
                    if s.starts_with("Скачивается · ") && s.contains(" из ") {
                        statuses += 1;
                    }
                }
            }
        }
    }
    shot(&host, "settings-ai-downloading");
    c.check(format!("download: «Скачивается · X из Y» + progress {pcts:?}"), statuses > 0 && pcts.len() >= 2);
    c.check("download: progress monotonic", pcts.windows(2).all(|w| w[0] <= w[1]));
    win.click(center(text_in(&host, ("llm", "fx-4b"), &ru(Key::CommonCancel)).expect("Отмена while downloading")));
    win.pump(0.1);
    c.check("download: cancel → «Скачать» again", pump_until(&win, 3.0, || text_in(&host, ("llm", "fx-4b"), &ru(Key::SettingsDownload)).is_some()));
    win.click(center(text_in(&host, ("llm", "fx-4b"), &ru(Key::SettingsDownload)).unwrap()));
    let installed = pump_until(&win, 15.0, || text_in(&host, ("llm", "fx-4b"), &ru(Key::SettingsUse)).is_some());
    c.check("download: resumed, verified, installed → «Выбрать»", installed && e.store.models().state("fx-4b") == ModelState::Installed);
    win.click(center(text_in(&host, ("llm", "fx-4b"), &ru(Key::SettingsUse)).unwrap()));
    win.pump(0.05);
    c.check("select: sage.model.llm = fx-4b → «Выбрана»", d().string(keys::MODEL_LLM).as_deref() == Some("fx-4b") && text_in(&host, ("llm", "fx-4b"), &ru(Key::SettingsSelected)).is_some());

    // Wrong pinned SHA → failure + retry.
    win.click(center(text_in(&host, ("llm", "fx-9b"), &ru(Key::SettingsDownload)).unwrap()));
    let failed = pump_until(&win, 15.0, || text_in(&host, ("llm", "fx-9b"), &ru(Key::ModelsFailed)).is_some());
    c.check("sha mismatch: «Не удалось скачать — проверьте сеть» + «Повторить»", failed && text_in(&host, ("llm", "fx-9b"), &ru(Key::ModelsRetry)).is_some());

    // DWQ: inline delete confirmation, cancelled → kept.
    let trash = host.frame_of_id(("llm", "qwen3-8b-dwq")).map(|r| Point::new(r.max_x() - 18.0 - 14.0, r.mid_y())).unwrap();
    win.click(trash);
    win.pump(0.05);
    c.check("dwq: trash asks «Удалить Qwen3 8B DWQ?»", has(&host, "Удалить Qwen3 8B DWQ?"));
    win.click(center(text_in(&host, ("llm", "qwen3-8b-dwq"), &ru(Key::CommonCancel)).unwrap()));
    win.pump(0.05);
    c.check("dwq: cancel keeps it installed (never auto-deleted)", dwq.join("model.safetensors").exists() && text_in(&host, ("llm", "qwen3-8b-dwq"), &ru(Key::SettingsUse)).is_some());

    // «Ещё 1 модель Qwen3» expands, «Свернуть» collapses.
    win.click(center(host.frame_of_text("Ещё 1 модель Qwen3").unwrap()));
    win.pump(0.05);
    c.check("more: Qwen3 8B shown + «Свернуть»", has(&host, "Qwen3 8B") && has(&host, &ru(Key::ModelsShowLess)));
    no_truncation(c, &host, &win, "settings ai (expanded)");
    win.click(center(host.frame_of_text(&ru(Key::ModelsShowLess)).unwrap()));
    win.pump(0.05);
    c.check("more: collapsed again", !has(&host, "Qwen3 8B"));
    e.store.models().cancel("fx-9b");
}

/// Pure row data (shared with onboarding).
fn row_data(c: &mut Checks) {
    set_language(AppLanguage::Ru);
    let spec = &CATALOG[1];
    let r = llm_row(spec, &ModelState::Downloading { done: 2_400_000_000, total: 5_800_000_000 }, false, 8_000_000_000);
    c.check(format!("row: downloading status «{}» + 41 %", r.status), r.status.starts_with("Скачивается · ") && r.progress.as_ref().map(|p| p.1.as_str()) == Some("41 %") && r.action == LlmAction::Cancel);
    let r = llm_row(spec, &ModelState::Verifying, false, 8_000_000_000);
    c.check("row: verifying «Проверяю файлы…»", r.status == ru(Key::ModelsVerifying) && r.action == LlmAction::Verifying);
    let r = llm_row(&CATALOG[0], &ModelState::NotInstalled, false, 8_000_000_000);
    c.check(format!("row: meta «{}», 16 GB model does not fit 8 GB", r.status), r.status.ends_with("для Mac от 16 ГБ") && !r.fits && r.action == LlmAction::Download);
    let r = llm_row(spec, &ModelState::Installed, true, 8_000_000_000);
    c.check("row: recommended badge + selected", r.badge == Some("Рекомендуем") && r.action == LlmAction::Selected);
}

fn main() {
    install_identity();
    let _ = SageFonts::register();
    SageTheme::apply(&sage_core::theme::ThemeState::default(), true);
    // 40 ms per 64 KB chunk ≈ 3 s per fixture: room to sample progress, capture and cancel mid-transfer.
    let hub = start_hub(Duration::from_millis(40));
    let mut c = Checks { failures: Vec::new() };
    // A panicking flow must not leave the scratch suite or the secret dir behind (statics never drop).
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        row_data(&mut c);
        segment_frames();
        header_flow(&mut c, &hub);
        footer_flow(&mut c, &hub);
        footer_fits(&mut c, &hub);
        settings_flow(&mut c, &hub);
    }));
    reset_suite();
    let _ = std::fs::remove_dir_all(secrets_dir());
    if let Err(p) = run {
        std::panic::resume_unwind(p);
    }
    c.check("no contained panics", contained_panics() == 0);
    if c.failures.is_empty() {
        println!("engine_ui: all checks passed");
    } else {
        println!("engine_ui: {} FAILED", c.failures.len());
        for f in &c.failures {
            println!("  - {f}");
        }
        std::process::exit(1);
    }
}

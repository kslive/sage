// W18 SageFirstRun — offscreen tests of onboarding B «Живое превью» and What's New 2.0 «Чат на сцене».
// Never-shown windows parked off screen (never key, never activated), scratch defaults suite removed at the
// end, temp vault/model dirs, a local Hugging Face mock (real honest download + SHA check) and the kit-cloud
// mock (key validation). No network, no microphone, no visible UI.
//
// Checks:
// * flows (language → folder → model → voice → download → ready) on temp suites, local and cloud, with the
//   keys 1.1.0 wrote (+ explicit model id, speech, engine), error + retry, Intel dimming of TinyASR;
// * honest progress (monotonic real percentages from the services), «Скачать и продолжить» only with downloads;
// * no truncation and everything inside the form column at the minimum window 920×620, en/ru;
// * step transition < 8 ms main thread (kit-ui render stats), animations settle, Reduce Motion = no animation;
// * What's New: shown copy, real freed-MB line (hidden without Whisper), CTA/Later/× write the version,
//   modal, entrance settles on the Reduce-Motion layout; 2.0.x release-notes card;
// * animation strips (FIRST_RUN_STRIPS=<dir>): entrance, tree, step transition, hand-off, What's New.
//
// This file has no inner attributes so the lab crate can `include!` it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use kit_cloud::mock::{MockScript, MockServer};
use kit_platform::prefs::Defaults;
use kit_secrets::{SecretStore, SystemKeychain};
use kit_ui::guard::contained_panics;
use kit_ui::prelude::*;
use kit_ui::testing::{TestWindow, animated_layers, display_layers, running_animated_layers};
use sage_ai::engine::{EngineConfig, EngineStore};
use sage_ai::models::{Arch, ModelFile, ModelGroup, ModelSpec, ModelsConfig, ModelsService};
use sage_app::ui::onboarding::{OnboardingDeps, OnboardingOutcome, left_width, onboarding_view, speech_option};
use sage_app::ui::whats_new::{WhatsNewFacts, release_notes_card, whats_new_showcase};
use sage_core::keys;
use sage_core::localization::{AppLanguage, Key, set_language, tr};
use sage_core::secrets::{DEEPSEEK_KEY_ACCOUNT, GLM_KEY_ACCOUNT, Secrets};
use sage_core::test_support::{ScratchSuite, clear_suite, install_identity};
use sage_design::prelude::*;
use sage_speech::{FixtureSource, SpeechBackends, SpeechPrefs, SpeechService, asr_config};
use sha2::{Digest, Sha256};

const MIN: Size = Size { width: 920.0, height: 620.0 };
const BIG: Size = Size { width: 1440.0, height: 900.0 };

static SUITE: LazyLock<ScratchSuite> = LazyLock::new(|| {
    install_identity();
    ScratchSuite::new("first-run")
});
static STORE: LazyLock<SecretStore> = LazyLock::new(|| {
    let id = install_identity();
    let dir = std::env::temp_dir().join(format!("sage-first-run-secrets-{}.noindex", std::process::id()));
    SecretStore::new(sage_core::secrets::config_for(id, dir), SUITE.defaults(), Box::new(SystemKeychain))
});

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
            sha256: LFS[i].then(|| if bad && i == 1 { ZERO_SHA } else { sha.as_str() }),
        })
        .collect()
}
static GOOD_FILES: LazyLock<Vec<ModelFile>> = LazyLock::new(|| manifest(false));
static BAD_FILES: LazyLock<Vec<ModelFile>> = LazyLock::new(|| manifest(true));

fn spec(id: &'static str, name: &'static str, repo: &'static str, files: &'static [ModelFile], ram: u8, group: ModelGroup) -> ModelSpec {
    ModelSpec {
        id,
        name,
        repo,
        revision: Some(REV),
        size_bytes: files.iter().map(|f| f.size).sum(),
        ram_gb: ram,
        group,
        arch: Arch::Qwen35,
        context_tokens: 4096,
        files,
        desc_key: "models.qwen35Desc",
    }
}
static CATALOG: LazyLock<[ModelSpec; 2]> = LazyLock::new(|| {
    [
        spec("fx-4b", "Fixture 4B", "sage-tests/fx-4b", GOOD_FILES.as_slice(), 8, ModelGroup::Recommended),
        spec("fx-9b", "Fixture 9B", "sage-tests/fx-9b", BAD_FILES.as_slice(), 16, ModelGroup::NewGen),
    ]
});

/// Minimal Hub: listing (true sizes + SHA-256) and bodies in 64 KB chunks, `delay` apart.
fn start_hub(delay: Duration) -> String {
    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    for spec in CATALOG.iter() {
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
    vault: PathBuf,
    engines: EngineStore,
    speech: SpeechService,
    _mock: MockServer,
}

fn reset_suite() {
    let s = Secrets(&STORE);
    s.delete(DEEPSEEK_KEY_ACCOUNT);
    s.delete(GLM_KEY_ACCOUNT);
    clear_suite(SUITE.name(), SUITE.defaults());
}

/// A synthetic vault: Inbox (2), Journal (4), Work/{Meetings 5, Projects 3, Reports 1}, one root note,
/// hidden + `assets` entries the tree must skip.
fn make_vault(root: &Path) -> PathBuf {
    let v = root.join("Notes");
    let note = |rel: &str| {
        let p = v.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "# synthetic\n").unwrap();
    };
    for i in 0..2 {
        note(&format!("Inbox/idea {i}.md"));
    }
    for i in 0..4 {
        note(&format!("Journal/2026-12-0{i}.md"));
    }
    for i in 0..5 {
        note(&format!("Work/Meetings/meeting {i}.md"));
    }
    for i in 0..3 {
        note(&format!("Work/Projects/project {i}.md"));
    }
    note("Work/Reports/q4.md");
    note("Read me.md");
    note(".obsidian/hidden.md");
    std::fs::create_dir_all(v.join("Work/assets")).unwrap();
    std::fs::write(v.join("Work/assets/x.png"), b"png").unwrap();
    v
}

fn env(tag: &str, hub: &str) -> Env {
    env_with_catalog(tag, hub, CATALOG.as_slice())
}

fn env_with_catalog(tag: &str, hub: &str, catalog: &'static [ModelSpec]) -> Env {
    reset_suite();
    let root = std::env::temp_dir().join(format!("sage-first-run-{tag}-{}.noindex", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let vault = make_vault(&root);
    let mock = MockServer::start(MockScript::default()).unwrap();
    let models = ModelsService::new(ModelsConfig { root: root.join("models"), endpoint: hub.to_owned(), catalog });
    let engines = EngineStore::new(EngineConfig { defaults: d(), secrets: Secrets(&STORE), client: mock.client(), models });
    let speech = SpeechService::with_backends(
        asr_config(&root.join("speech"), true),
        SpeechPrefs::Suite(Arc::new(Defaults::suite(SUITE.name()).unwrap())),
        SpeechBackends::fixture(FixtureSource::factory(Arc::new(vec![0.0; 1600]), None)),
    );
    Env { root, vault, engines, speech, _mock: mock }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn deps(e: &Env, motion: bool) -> OnboardingDeps {
    let vault = e.vault.clone();
    OnboardingDeps {
        engines: e.engines.clone(),
        speech: e.speech.clone(),
        defaults: d(),
        motion,
        pick_folder: Rc::new(move || Some(vault.clone())),
        physical_memory: 8_000_000_000,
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

fn t(lang: AppLanguage, k: Key) -> String {
    tr(lang, k).to_owned()
}

fn has(host: &Host, s: &str) -> bool {
    host.texts().iter().any(|(x, _)| x == s)
}

fn has_prefix(host: &Host, s: &str) -> bool {
    host.texts().iter().any(|(x, _)| x.starts_with(s))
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

/// Texts of the form column must be whole and inside it (minimum window rule).
fn layout_checks(c: &mut Checks, host: &Host, size: Size, tag: &str) {
    shot(host, size, &tag.replace(' ', "-"));
    let lw = left_width(size.width);
    let cut: Vec<(String, Rect)> = host.truncated_texts().into_iter().filter(|(_, r)| r.min_x() < lw).collect();
    c.check(format!("{tag}: no truncated text in the form {cut:?}"), cut.is_empty());
    let outside: Vec<(String, Rect)> = host
        .texts()
        .into_iter()
        .filter(|(_, r)| r.min_x() < lw && (r.max_x() > lw + 0.5 || r.min_y() < -0.5 || r.max_y() > size.height + 0.5) && r.size.height > 0.0)
        .collect();
    c.check(format!("{tag}: form texts inside the column {outside:?}"), outside.is_empty());
}

/// Clicks the primary nav button (its title).
fn click(c: &mut Checks, win: &TestWindow, text: &str, tag: &str) {
    let ok = win.click_text(text);
    c.check(format!("{tag}: clicked «{text}»"), ok);
    win.pump(0.05);
}

// ── flows ───────────────────────────────────────────────────────────────────────────────────────

/// Inspect the shipping catalogue without requesting or installing any weights.
fn picker(c: &mut Checks, hub: &str) {
    use AppLanguage::{En, Ru};
    for (lang, dark, mem, size) in [(Ru, true, 48, Size { width: 1198.0, height: 862.0 }), (Ru, true, 8, MIN), (En, false, 16, MIN)] {
        let tag = format!("picker-{lang:?}-{mem}");
        let e = env_with_catalog(&tag, hub, sage_ai::models::catalog::all());
        d().set_string(keys::LANGUAGE, if lang == Ru { "ru" } else { "en" });
        SageTheme::apply(&sage_core::theme::ThemeState::default(), dark);
        let mut dp = deps(&e, false);
        dp.physical_memory = mem * 1024 * 1024 * 1024;
        let host = Host::new(move || onboarding_view(dp.clone(), Rc::new(|_| {})));
        host.set_color_scheme(Some(if dark { ColorScheme::Dark } else { ColorScheme::Light }));
        let win = window(&host, size);
        win.pump(0.15);
        click(c, &win, &t(lang, Key::ObContinueAction), &tag);
        click(c, &win, &t(lang, Key::ObChooseFolder), &tag);
        c.check("catalog: vault ready", pump_until(&win, 4.0, || has(&host, "Work")));
        click(c, &win, &t(lang, Key::ObContinueAction), &tag);
        win.pump(0.15);
        c.check(format!("{tag}: all local choices"), sage_ai::models::catalog::all().iter()
            .filter(|m| !m.is_previous_gen()).all(|m| has(&host, m.name)));
        let details = host.frame_of_id("model-details").expect("local model details");
        c.check(format!("{tag}: summary below preview"), details.min_x() >= left_width(size.width) &&
            details.max_x() <= size.width && details.max_y() <= size.height);
        c.check(format!("{tag}: M5 Pro, context, physical RAM"), has_prefix(&host, "≈90 ") &&
            has_prefix(&host, if lang == Ru { "40 960 " } else { "40,960 " }) &&
            has(&host, &format!("{mem} {}", t(lang, Key::ObUnitGb))));
        for (model, speed) in [("Qwen3.5 2B", "≈170 "), ("GigaChat 3.1 Lightning", "≈130 "), ("Qwen3.5 4B", "≈90 ")] {
            click(c, &win, model, &tag);
            c.check(format!("{tag}: {model} updates speed"), has_prefix(&host, speed));
            let cut = host.truncated_texts();
            c.check(format!("{tag}: {model} fits {cut:?}"), cut.is_empty());
        }
        layout_checks(c, &host, size, &tag);
        click(c, &win, "Qwen3.5 9B", &tag);
        win.pump(0.15);
        c.check(format!("{tag}: 9B reference speed"), has_prefix(&host, "≈52 "));
        layout_checks(c, &host, size, &format!("{tag}-9b"));
        click(c, &win, &t(lang, Key::ObContinueAction), &tag);
        win.pump(0.15);
        c.check(format!("{tag}: speech choices"), has(&host, "TinyASR") && has(&host, "GigaAM v3"));
        c.check(format!("{tag}: microphone has its own memory hints"),
            host.frame_of_id("model-details").is_none() && host.texts().iter().filter(|(s, _)| s.starts_with("≈1 ")).count() == 2);
        layout_checks(c, &host, size, &format!("{tag}-speech"));
    }
    SageTheme::apply(&sage_core::theme::ThemeState::default(), true);
}

/// Local engine, en, Reduce Motion: every step, a real download with honest progress, finish keys.
fn local_flow(c: &mut Checks, hub: &str) {
    let e = env("local", hub);
    d().set_string(keys::LANGUAGE, "ru");
    let done: Rc<RefCell<Option<OnboardingOutcome>>> = Rc::new(RefCell::new(None));
    let dn = done.clone();
    let dp = deps(&e, false);
    let host = Host::new(move || onboarding_view(dp.clone(), Rc::new({ let dn = dn.clone(); move |o| *dn.borrow_mut() = Some(o) })));
    host.set_color_scheme(Some(ColorScheme::Dark));
    let win = window(&host, MIN);
    win.pump(0.2);
    let ru = AppLanguage::Ru;
    c.check("local: rail labels", ["ob.rail.language", "ob.rail.folder", "ob.rail.ai", "ob.rail.voice", "ob.rail.ready"].iter().all(|k| has(&host, tr(ru, Key::from_name(k).unwrap()))));
    c.check("local: welcome (ru)", has(&host, &t(ru, Key::ObLangTitle)));
    c.check("local: preview greets", has(&host, &t(ru, Key::ObPvHello)));
    check_cursor(c, &win, "English", true);
    check_cursor(c, &win, &t(ru, Key::ObLangTitle), false);
    check_cursor(c, &win, &t(ru, Key::ObContinueAction), true);
    layout_checks(c, &host, MIN, "local ru step 1");
    click(c, &win, "English", "local");
    let en = AppLanguage::En;
    c.check("local: language switched live", has(&host, &t(en, Key::ObLangTitle)) && d().string(keys::LANGUAGE).as_deref() == Some("en"));
    layout_checks(c, &host, MIN, "local en step 1");
    click(c, &win, &t(en, Key::ObContinueAction), "local");
    c.check("local: folder step", has(&host, &t(en, Key::ObFolderTitle)));
    // Continue is inert without a folder.
    check_cursor(c, &win, &t(en, Key::ObChooseFolder), true);
    check_cursor(c, &win, &t(en, Key::ObContinueAction), false);
    click(c, &win, &t(en, Key::ObContinueAction), "local (no folder)");
    c.check("local: folder required", has(&host, &t(en, Key::ObFolderTitle)));
    layout_checks(c, &host, MIN, "local en step 2");
    click(c, &win, &t(en, Key::ObChooseFolder), "local");
    let scanned = pump_until(&win, 5.0, || host.texts().iter().any(|(x, _)| x.ends_with("16 notes · 6 folders")));
    c.check("local: folder scanned (real tree)", scanned);
    let stats = host.texts().into_iter().find(|(x, _)| x.contains("notes ·")).map(|(x, _)| x);
    c.check(format!("local: stats = 16 notes · 6 folders ({stats:?})"), stats.as_deref().is_some_and(|s| s.ends_with("16 notes · 6 folders")));
    c.check("local: preview tree shows real folders", ["Inbox", "Journal", "Work"].iter().all(|n| has(&host, n)) && !has(&host, "assets"));
    c.check("local: greeting knows the folder", has_prefix(&host, "I see “Notes”: 16 notes in 6 folders"));
    layout_checks(c, &host, MIN, "local en step 2 picked");
    click(c, &win, &t(en, Key::ObContinueAction), "local");
    c.check("local: AI step", has(&host, &t(en, Key::ObAiTitle)));
    c.check("local: example question about the real folder", has(&host, "What's in the “Work” folder?"));
    c.check("local: example answer lists real subfolders", host.texts().iter().any(|(x, _)| x.contains("Meetings (5)") && x.contains("Projects (3)") && x.contains("Reports (1)")));
    c.check("local: subfolders open in the tree", has(&host, "Meetings") && has(&host, "Reports"));
    c.check("local: models listed with sizes", has(&host, "Fixture 4B") && has(&host, "Fixture 9B"));
    c.check("local: 16 GB model flagged on an 8 GB Mac", has(&host, "Needs 16 GB of memory"));
    layout_checks(c, &host, MIN, "local en step 3");
    click(c, &win, &t(en, Key::ObContinueAction), "local");
    c.check("local: voice step", has(&host, &t(en, Key::ObVoiceTitle)) && has(&host, "TinyASR") && has(&host, "GigaAM v3"));
    c.check("local: downloads ahead → «Download and continue»", has(&host, &t(en, Key::ObDownloadContinue)));
    layout_checks(c, &host, MIN, "local en step 4");
    click(c, &win, &t(en, Key::ModelsWhisperNone), "local");
    c.check("local: still downloading the model", has(&host, &t(en, Key::ObDownloadContinue)));
    click(c, &win, &t(en, Key::ObDownloadContinue), "local");
    c.check("local: download step", has(&host, &t(en, Key::ObDlTitle)));
    // The pinned nav is hidden and inert while downloading.
    win.click_text(&t(en, Key::ObOpenSage));
    win.pump(0.02);
    c.check("local: nav inert while downloading", done.borrow().is_none());
    // Honest progress: the ring's percentages come from real bytes and only grow.
    let mut seen: Vec<i64> = Vec::new();
    let finished = pump_until(&win, 30.0, || {
        for (x, _) in host.texts() {
            if let Some(n) = x.strip_suffix('%').and_then(|n| n.parse::<i64>().ok())
                && seen.last() != Some(&n)
            {
                seen.push(n);
            }
        }
        has(&host, &t(en, Key::ObReadyTitle))
    });
    c.check(format!("local: download finished → «All set!» (ring {seen:?})"), finished);
    c.check(format!("local: progress monotonic {seen:?}"), seen.windows(2).all(|w| w[0] <= w[1]));
    c.check("local: intermediate progress shown", seen.iter().any(|p| *p > 0 && *p < 100));
    c.check("local: ready chips", has(&host, "Notes") && has(&host, "On Mac · Fixture 4B") && has(&host, &t(en, Key::ModelsWhisperNone)) && has(&host, "English"));
    c.check("local: preview says done", has(&host, &t(en, Key::ObPvReady)));
    layout_checks(c, &host, MIN, "local en ready");
    click(c, &win, &t(en, Key::ObOpenSage), "local");
    let out = done.borrow().clone();
    c.check(format!("local: finished without motion at once ({out:?})"), out.as_ref().is_some_and(|o| o.vault == e.vault && o.first_prompt.is_none()));
    c.check("local: sage.onboarded", d().bool(keys::ONBOARDED) == Some(true));
    c.check("local: sage.vault.path", d().string(keys::VAULT_PATH).as_deref() == Some(e.vault.to_str().unwrap()));
    c.check("local: sage.vault.bookmark", d().data(keys::VAULT_BOOKMARK).is_some_and(|b| !b.is_empty()));
    c.check("local: explicit sage.model.llm", d().string(keys::MODEL_LLM).as_deref() == Some("fx-4b"));
    c.check("local: sage.speech.model = off", d().string(keys::SPEECH_MODEL).as_deref() == Some("off"));
    c.check("local: sage.ai.engine = local", d().string(keys::AI_ENGINE).as_deref() == Some("local"));
    c.check("local: sage.whatsnew.version = this version", d().string(keys::WHATSNEW_VERSION).as_deref() == Some(sage_core::APP_VERSION));
    c.check("local: model installed", e.engines.models().state("fx-4b").is_installed());
    drop(win);
}

/// DeepSeek with key validation (ru), voice off → nothing to download → «Всё готово!» at once; a prompt
/// finishes with `first_prompt`.
fn cloud_flow(c: &mut Checks, hub: &str) {
    let e = env("cloud", hub);
    d().set_string(keys::LANGUAGE, "ru");
    let ru = AppLanguage::Ru;
    let done: Rc<RefCell<Option<OnboardingOutcome>>> = Rc::new(RefCell::new(None));
    let dn = done.clone();
    let dp = deps(&e, false);
    let host = Host::new(move || onboarding_view(dp.clone(), Rc::new({ let dn = dn.clone(); move |o| *dn.borrow_mut() = Some(o) })));
    host.set_color_scheme(Some(ColorScheme::Light));
    let win = window(&host, MIN);
    win.pump(0.2);
    let cont = t(ru, Key::ObContinueAction);
    click(c, &win, &cont, "cloud");
    click(c, &win, &t(ru, Key::ObChooseFolder), "cloud");
    pump_until(&win, 5.0, || has(&host, "Notes"));
    click(c, &win, &cont, "cloud");
    click(c, &win, "DeepSeek", "cloud");
    c.check("cloud: key field + verify button", has(&host, &t(ru, Key::ObVerifyKey)));
    c.check("cloud: privacy note names the provider", host.texts().iter().any(|(x, _)| x.contains("серверы DeepSeek")));
    click(c, &win, &cont, "cloud (no key)");
    c.check("cloud: continue needs an active key", has(&host, &t(ru, Key::ObAiTitle)) && !has(&host, &t(ru, Key::ObVoiceTitle)));
    layout_checks(c, &host, MIN, "cloud ru step 3 key");
    let verify = host.frame_of_text(&t(ru, Key::ObVerifyKey)).unwrap_or_default();
    let field = Point::new(verify.min_x() - 80.0, verify.mid_y());
    let focus = win.driver().focus_text_field_at(field);
    c.check("cloud: key field focusable", focus);
    // The kit-cloud mock rejects exactly `mock-401`; appending to it below makes a valid key.
    win.type_text("mock-401");
    win.pump(0.05);
    click(c, &win, &t(ru, Key::ObVerifyKey), "cloud");
    let rejected = pump_until(&win, 5.0, || has(&host, &t(ru, Key::ObKeyInvalid)));
    c.check("cloud: rejected key explained", rejected);
    c.check("cloud: rejected key not stored", Secrets(&STORE).non_empty(DEEPSEEK_KEY_ACCOUNT).is_none());
    win.driver().focus_text_field_at(field);
    win.driver().key(KeyEquivalent::Char('\u{F72B}'), Modifiers::NONE); // End: caret after the text
    win.type_text("-sk-onboarding-1");
    win.pump(0.05);
    click(c, &win, &t(ru, Key::ObVerifyKey), "cloud");
    let active = pump_until(&win, 5.0, || has(&host, &t(ru, Key::SettingsEngineKeyActive)));
    c.check("cloud: valid key active", active);
    c.check("cloud: models listed from GET /models", has(&host, "deepseek-flash") && has(&host, "deepseek-v4-pro"));
    c.check("cloud: preview chip shows the cloud model", has(&host, "DeepSeek · deepseek-flash"));
    c.check("cloud: no local model measurements", host.frame_of_id("model-details").is_none());
    layout_checks(c, &host, MIN, "cloud ru step 3 models");
    click(c, &win, "deepseek-v4-pro", "cloud");
    c.check("cloud: chip follows the model pick", has(&host, "DeepSeek · deepseek-v4-pro"));
    click(c, &win, &cont, "cloud");
    click(c, &win, &t(ru, Key::ModelsWhisperNone), "cloud");
    c.check("cloud: nothing to download → «Продолжить»", has(&host, &cont) && !has(&host, &t(ru, Key::ObDownloadContinue)));
    click(c, &win, &cont, "cloud");
    c.check("cloud: straight to «Всё готово!»", has(&host, &t(ru, Key::ObReadyTitle)) && has_prefix(&host, "Sage настроен. Отвечает DeepSeek"));
    layout_checks(c, &host, MIN, "cloud ru ready");
    let q = "Что лежит в папке «Work»?";
    c.check("cloud: «Попробуйте спросить» uses the real folder", has(&host, q));
    click(c, &win, q, "cloud");
    let out = done.borrow().clone();
    c.check(format!("cloud: prompt finishes with first_prompt ({out:?})"), out.as_ref().is_some_and(|o| o.first_prompt.as_deref() == Some(q)));
    c.check("cloud: sage.ai.engine = deepseek", d().string(keys::AI_ENGINE).as_deref() == Some("deepseek"));
    c.check("cloud: sage.deepseek.model = pick", d().string(keys::DEEPSEEK_MODEL).as_deref() == Some("deepseek-v4-pro"));
    c.check("cloud: key stored", Secrets(&STORE).non_empty(DEEPSEEK_KEY_ACCOUNT).is_some());
    c.check("cloud: explicit sage.model.llm too", d().string(keys::MODEL_LLM).as_deref() == Some("fx-4b"));
    c.check("cloud: sage.language = ru", d().string(keys::LANGUAGE).as_deref() == Some("ru"));
    drop(win);
}

/// A download that fails verification: ring error, message, «Повторить загрузку» restarts it.
fn error_flow(c: &mut Checks, hub: &str) {
    let e = env("error", hub);
    d().set_string(keys::LANGUAGE, "ru");
    let ru = AppLanguage::Ru;
    let dp = deps(&e, false);
    let host = Host::new(move || onboarding_view(dp.clone(), Rc::new(|_| {})));
    host.set_color_scheme(Some(ColorScheme::Dark));
    let win = window(&host, MIN);
    win.pump(0.2);
    let cont = t(ru, Key::ObContinueAction);
    click(c, &win, &cont, "error");
    click(c, &win, &t(ru, Key::ObChooseFolder), "error");
    pump_until(&win, 5.0, || has(&host, "Notes"));
    click(c, &win, &cont, "error");
    click(c, &win, "Fixture 9B", "error");
    click(c, &win, &cont, "error");
    click(c, &win, &t(ru, Key::ModelsWhisperNone), "error");
    click(c, &win, &t(ru, Key::ObDownloadContinue), "error");
    let failed = pump_until(&win, 30.0, || has(&host, &t(ru, Key::ObDlErrorMsg)));
    c.check("error: failure explained", failed && has(&host, &t(ru, Key::ObRetry)) && has(&host, "⚠️"));
    layout_checks(c, &host, MIN, "error ru");
    click(c, &win, &t(ru, Key::ObRetry), "error");
    // The retry reaches the service again (the transfer is resumed/re-verified; with a bad pinned SHA it
    // fails again — honestly, no fake success).
    let failed_again = pump_until(&win, 30.0, || has(&host, &t(ru, Key::ObDlErrorMsg)));
    c.check("error: still honest after retry (fails again)", failed_again);
    c.check("error: not onboarded", d().bool(keys::ONBOARDED).is_none());
    drop(win);
}

/// TinyASR on an Intel Mac: dimmed, «Только для Apple Silicon», not selectable; GigaAM recommended.
fn intel_row(c: &mut Checks) {
    let p = palette();
    let rows: Vec<sage_speech::SpeechRow> = sage_speech::CATALOG
        .iter()
        .map(|spec| sage_speech::SpeechRow {
            spec,
            recommended: spec.id == "gigaam-v3-rnnt",
            available: spec.id != "tinyasr-en-ru-uk",
            selected: false,
            state: sage_speech::RowState::Absent,
        })
        .collect();
    let picked = Rc::new(Cell::new(0));
    let pk = picked.clone();
    let rows2 = rows.clone();
    let host = Host::new(move || {
        let pk = pk.clone();
        VStack::new(rows2.iter().map(|r| speech_option(&p, AppLanguage::Ru, r, false, Rc::new({ let pk = pk.clone(); move || pk.set(pk.get() + 1) }))).collect::<Vec<_>>())
            .spacing(10.0)
            .padding(20.0)
            .into_view()
    });
    let win = window(&host, Size::new(480.0, 300.0));
    win.pump(0.1);
    c.check("intel: «Только для Apple Silicon» on TinyASR", has(&host, &t(AppLanguage::Ru, Key::SpeechAppleSiliconOnly)));
    c.check("intel: GigaAM recommended", has(&host, &t(AppLanguage::Ru, Key::ModelsRecommended)));
    win.click_text("TinyASR");
    win.pump(0.05);
    c.check("intel: TinyASR not selectable", picked.get() == 0);
    win.click_text("GigaAM v3");
    win.pump(0.05);
    c.check("intel: GigaAM selectable", picked.get() == 1);
    drop(win);
}

/// A real host with the shipping catalog, both compact and regular. No
/// request or download is needed for either path. Timed strips inspect one
/// Core Animation commit; live reversals below also pump the AppKit run loop.
fn conversation_transitions(c: &mut Checks, hub: &str) {
    let save = std::env::var_os("FIRST_RUN_FRAMES").map(PathBuf::from);
    if let Some(dir) = &save {
        std::fs::create_dir_all(dir).unwrap();
    }
    for size in [MIN, Size::new(1180.0, 792.0)] {
        let w = size.width as usize;
        let e = env_with_catalog(&format!("thread-{w}"), hub, sage_ai::models::catalog::all());
        d().set_string(keys::LANGUAGE, "ru");
        let mut dp = deps(&e, true);
        dp.physical_memory = 48 * 1024 * 1024 * 1024;
        let host = Host::new(move || onboarding_view(dp.clone(), Rc::new(|_| {})));
        host.set_color_scheme(Some(ColorScheme::Dark));
        let win = window(&host, size);
        win.pump(0.7);
        let ru = AppLanguage::Ru;
        let t = |k| t(ru, k);
        let cont = t(Key::ObContinueAction);
        let back = t(Key::CommonBack);
        let anchors = || ["ob.head", "ob.thread", "ob.greeting", "ob.composer", "ob.draft"]
            .map(|id| host.frame_of_id(id).unwrap_or_else(|| panic!("missing {id}")));
        let fixed = anchors();
        let press = |s: &str| {
            assert!(win.click_text(s), "missing {s} at {w}");
            kit_ui::render_now();
            kit_ui::render_now(); // commit the incoming rows' on_appear state
        };
        let check = |name: &str, title: &str, expected: &str| {
            let at = anchors();
            assert_eq!(fixed, at, "chat shifted at {name}, width {w}");
            assert!(host.texts().iter().any(|(s, r)| s.contains(expected) && r.min_x() >= left_width(size.width)),
                "wrong preview at {name}: {expected}");
            let form = host.frame_of_text(title).expect("current title");
            let body = host.frame_of_id("ob.answer").expect("reply");
            assert!(body.max_y() <= at[3].min_y() && body.min_y() > at[2].max_y(), "reply clipped {body:?}, {at:?}");
            let lang = if name == "english" { AppLanguage::En } else { ru };
            let step_titles = [Key::ObLangTitle, Key::ObFolderTitle, Key::ObAiTitle, Key::ObVoiceTitle];
            assert_eq!(step_titles.iter().filter(|&&key| has(&host, tr(lang, key))).count(), 1, "two forms at {name}");
            let Some(dir) = &save else { return };
            win.window().display();
            display_layers(&host.ns_view());
            let times: Vec<_> = (0..=36).map(|i| f64::from(i) / 120.0)
                .chain((1..=15).map(|i| 0.30 + f64::from(i) * 0.04)).collect();
            let frames = kit_ui::testing::capture_presentation_series(&host, 1.0, &times).unwrap();
            let mut rows = String::from("time\theading\tgreeting\treply\tdraft\n");
            let mut heading_min = usize::MAX;
            let mut greeting_min = usize::MAX;
            let mut ink_counts = Vec::new();
            for (i, img) in frames.iter().enumerate() {
                let ink = |r: Rect, pad: f64| {
                    let x1 = ((r.max_x() + pad).ceil() as usize).min(w);
                    let x0 = (r.min_x() - pad).floor() as usize;
                    let y1 = ((r.max_y() + pad).ceil() as usize).min(img.height as usize);
                    let y0 = (r.min_y() - pad).floor() as usize;
                    (y0..y1).map(|y| img.data[4 * (y*w+x0)..4 * (y*w+x1)]
                        .chunks_exact(4).filter(|p| p[0] > 72 && p[1] > 72 && p[2] > 72).count()).sum::<usize>()
                };
                let (heading, greeting) = (ink(form, 9.0), ink(at[2], 0.0));
                heading_min = heading_min.min(heading);
                greeting_min = greeting_min.min(greeting);
                let (reply, draft) = (ink(body, 0.0), ink(at[4], 0.0));
                rows.push_str(&format!("{:.6}\t{heading}\t{greeting}\t{reply}\t{draft}\n", times[i]));
                ink_counts.push((reply, draft));
                if !cfg!(debug_assertions) || matches!(i, 0 | 16 | 32 | 51) {
                    img.write_png(&dir.join(format!("{w}-{name}-{i:03}.png"))).unwrap();
                }
            }
            std::fs::write(dir.join(format!("{w}-{name}.tsv")), rows).unwrap();
            println!("thread {w} {name} visible pixels min {heading_min}/{greeting_min}, frames {}", frames.len());
            assert!(heading_min > 28 && greeting_min > 34, "empty title or chat at {name}");
            let (answer_end, draft_end) = *ink_counts.last().unwrap();
            if matches!(name, "english" | "folder" | "ai" | "voice" | "quiet" | "reverse") {
                assert!(ink_counts[0].0 > 0 && ink_counts[0].0 * 2 < answer_end, "answer not revealing at {name}");
                assert!(ink_counts.iter().any(|&(n, _)| n * 4 > answer_end && n * 4 < 3 * answer_end));
            }
            if matches!(name, "cloud" | "local" | "model") {
                assert!(ink_counts[0].1 * 2 < draft_end, "draft not revealing at {name}");
                assert!(ink_counts.iter().all(|&(n, _)| n == answer_end), "replayed the unchanged answer at {name}");
            }
        };
        check("welcome", &t(Key::ObLangTitle), &t(Key::ObPvLanguageQ));
        press("English");
        check("english", tr(AppLanguage::En, Key::ObLangTitle), tr(AppLanguage::En, Key::ObPvLanguageQ));
        press("Русский");
        win.pump(0.42);
        press(&cont);
        check("folder", &t(Key::ObFolderTitle), &t(Key::ObPvFolderQ));
        press(&t(Key::ObChooseFolder));
        assert!(pump_until(&win, 4.0, || has(&host, "Work")));
        check("scanned", &t(Key::ObFolderTitle), "Вижу «Notes»");
        press(&cont);
        check("ai", &t(Key::ObAiTitle), "Qwen3.5 4B,");
        let selector = || host.frame_of_id(("ob.engine-option", "local")).unwrap();
        let local = selector();
        press("DeepSeek");
        check("cloud", &t(Key::ObAiTitle), "DeepSeek");
        assert_eq!(local, selector(), "local → cloud moved the switcher");
        press("GLM");
        assert_eq!(local, selector(), "GLM moved the switcher");
        press(&t(Key::EngineLocal));
        check("local", &t(Key::ObAiTitle), "Qwen3.5 4B,");
        assert_eq!(local, selector());
        press("Qwen3.5 2B");
        check("model", &t(Key::ObAiTitle), "Qwen3.5 2B,");
        press(&cont);
        check("voice", &t(Key::ObVoiceTitle), "TinyASR распознает");
        press("GigaAM v3");
        check("giga", &t(Key::ObVoiceTitle), "GigaAM v3 распознает");
        press(&t(Key::ModelsWhisperNone));
        check("quiet", &t(Key::ObVoiceTitle), &t(Key::ObPvTypingA));
        for _ in 0..3 {
            press(&back);
            win.pump(0.03);
            press(&cont);
            win.pump(0.025);
        }
        press(&back);
        check("reverse", &t(Key::ObAiTitle), "Qwen3.5 2B,");
        win.pump(0.94);
        c.check(format!("thread {w}: rapid reversals keep last selection, no outgoing voice or stale draft"),
            anchors() == fixed && !has(&host, &t(Key::ObVoiceTitle)) && has_prefix(&host, "Qwen3.5 2B,"));
        let view = host.ns_view();
        let attached = animated_layers(&view);
        let running = running_animated_layers(&view);
        if !attached.is_empty() {
            println!("thread {w}: still attached after parking: {attached:?}");
        }
        c.check(format!("thread {w}: transcript settled after reversals ({running:?})"), running.is_empty());
    }
}

/// Motion on: entrance animates, a step transition costs < 8 ms on main, the leaving pane goes, the
/// hand-off ends with `on_finish` after the animation.
fn motion_checks(c: &mut Checks, hub: &str, strips: Option<&Path>) {
    let e = env("motion", hub);
    d().set_string(keys::LANGUAGE, "ru");
    let ru = AppLanguage::Ru;
    let finished_at: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    let fa = finished_at.clone();
    let dp = deps(&e, true);
    let host = Host::new(move || onboarding_view(dp.clone(), Rc::new({ let fa = fa.clone(); move |_| fa.set(Some(Instant::now())) })));
    host.set_color_scheme(Some(ColorScheme::Dark));
    let size = Size::new(1180.0, 760.0);
    let win = window(&host, size);
    let view = host.ns_view();
    let mut sheets: Vec<(&str, Vec<Frame>)> = Vec::new();
    let entrance = sample(&win, &host, size, &[0.0, 0.15, 0.3, 0.45, 0.6, 0.8, 1.0, 1.4]);
    // The greeting starts at 0.54 s. Allow two seconds from the first frame for the whole entrance.
    win.pump(0.6);
    display_layers(&view);
    let running = running_animated_layers(&view);
    c.check(format!("motion: entrance settled by 2.0 s (left: {running:?})"), running.is_empty());
    sheets.push(("ob-b-entrance", entrance));
    let cont = t(ru, Key::ObContinueAction);
    win.click_text(&cont);
    win.pump(0.6);
    // Tree assembles after the pick.
    win.click_text(&t(ru, Key::ObChooseFolder));
    pump_until(&win, 5.0, || has(&host, "Notes"));
    let tree = sample(&win, &host, size, &[0.0, 0.06, 0.12, 0.18, 0.24, 0.32, 0.42, 0.6]);
    sheets.push(("ob-b-tree", tree));
    win.pump(0.4);
    // Folder → AI: render cost of the transition on the main thread.
    kit_ui::host::record_render_stats(true);
    let _ = kit_ui::host::take_render_stats();
    win.click_text(&cont);
    let step = sample(&win, &host, size, &[0.0, 0.08, 0.16, 0.28, 0.42, 0.6, 0.85, 1.2]);
    sheets.push(("ob-b-step", step));
    let stats = kit_ui::host::take_render_stats();
    kit_ui::host::record_render_stats(false);
    let worst = stats.iter().map(|s| s.total).max().unwrap_or_default();
    let first = stats.first().map(|s| s.total).unwrap_or_default();
    println!("     step transition renders: {} · first {:.2} ms · worst {:.2} ms", stats.len(), first.as_secs_f64() * 1e3, worst.as_secs_f64() * 1e3);
    sage_bench::Report::new("first run").metric("onboarding_transition_main_ms_max", worst.as_secs_f64() * 1e3, "ms", Some(8.0));
    for s in &stats {
        println!("       {s:?}");
    }
    // The 8 ms budget is a release-build number (debug layout/commit runs ~5× slower): enforced in
    // release, reported in debug.
    let ms = worst.as_secs_f64() * 1e3;
    if cfg!(debug_assertions) {
        println!("     (debug build: step transition {ms:.2} ms — the 8 ms budget is checked in --release)");
    } else {
        c.check(format!("motion: step transition < 8 ms main ({ms:.2} ms)"), !stats.is_empty() && worst < Duration::from_millis(8));
    }
    win.pump(1.0);
    display_layers(&view);
    let left = running_animated_layers(&view);
    c.check(format!("motion: transition settled (only the background loop left: {left:?})"), left.is_empty());
    c.check("motion: leaving pane removed", !has(&host, &t(ru, Key::ObFolderTitle)));
    // Voice off + local model → download; Reduce-Motion independent; then the hand-off.
    win.click_text(&cont);
    win.pump(0.4);
    win.click_text(&t(ru, Key::ModelsWhisperNone));
    win.pump(0.1);
    win.click_text(&t(ru, Key::ObDownloadContinue));
    pump_until(&win, 30.0, || has(&host, &t(ru, Key::ObReadyTitle)));
    win.pump(0.8);
    let t0 = Instant::now();
    win.click_text(&t(ru, Key::ObOpenSage));
    let handoff = sample(&win, &host, size, &[0.0, 0.08, 0.16, 0.24, 0.34, 0.46, 0.62, 0.74]);
    sheets.push(("ob-b-handoff", handoff));
    pump_until(&win, 2.0, || finished_at.get().is_some());
    let took = finished_at.get().map(|t1| t1.duration_since(t0).as_secs_f64());
    c.check(format!("motion: hand-off ends with on_finish after the animation ({took:?} s)"), took.is_some_and(|s| (0.6..1.5).contains(&s)));
    drop(win);
    if let Some(dir) = strips {
        for (name, frames) in sheets {
            write_sheet(dir, name, &frames);
        }
    }
}

// ── What's New ──────────────────────────────────────────────────────────────────────────────────

fn check_cursor(c: &mut Checks, win: &TestWindow, label: &str, hand: bool) {
    let r = win.host().frame_of_text(label).unwrap();
    win.driver().move_to(Point::new(r.mid_x(), r.mid_y()));
    c.check(format!("pointer over {label} (hand={hand})"), kit_ui::testing::cursor_is(Cursor::PointingHand) == hand);
}

fn whats_new_checks(c: &mut Checks, strips: Option<&Path>) {
    reset_suite();
    for lang in [AppLanguage::Ru, AppLanguage::En] {
        set_language(lang);
        for size in [MIN, BIG] {
            let tag = format!("whats-new {lang:?} {}×{}", size.width, size.height);
            for freed in [Some(148_000_000u64), None] {
                let tried = Rc::new(Cell::new(0));
                let closed = Rc::new(Cell::new(0));
                let behind = Rc::new(Cell::new(0));
                let (tr2, cl, bh) = (tried.clone(), closed.clone(), behind.clone());
                let facts = WhatsNewFacts { whisper_freed_bytes: freed, had_deepseek_key: freed.is_some(), engine_label: "На Mac · Qwen3.5 4B".into(), engine_local: true };
                let f2 = facts.clone();
                let host = Host::new(move || {
                    let (tr2, cl, bh) = (tr2.clone(), cl.clone(), bh.clone());
                    ZStack::new(views![
                        Button::new(move || bh.set(bh.get() + 1), Color::hex("#336699").into_view()).button_style(ButtonStyle::Plain),
                        whats_new_showcase(d(), f2.clone(), false, Rc::new(move || tr2.set(tr2.get() + 1)), Rc::new(move || cl.set(cl.get() + 1))),
                    ])
                    .into_view()
                });
                host.set_color_scheme(Some(ColorScheme::Dark));
                let win = window(&host, size);
                win.pump(0.2);
                let texts = host.texts();
                if freed.is_some() {
                    shot(&host, size, &format!("showcase-{lang:?}-{}", size.width));
                }
                let outside: Vec<&(String, Rect)> = texts
                    .iter()
                    .filter(|(_, r)| r.min_x() < -0.5 || r.min_y() < -0.5 || r.max_x() > size.width + 0.5 || r.max_y() > size.height + 0.5)
                    .collect();
                c.check(format!("{tag}: every text inside {outside:?}"), outside.is_empty());
                let cut = host.truncated_texts();
                c.check(format!("{tag}: no truncation {cut:?}"), cut.is_empty());
                // Headline accent tail is a tx → accent gradient (mockup `.hl em`), not a solid accent:
                // fully lit glyph pixels with a red/green ratio between accent (0.39) and tx (1.0) exist.
                if let (Some(hl), Ok(img)) = (host.frame_of_text(&t(lang, Key::WnHero)), kit_ui::testing::capture_presentation(&host, 1.0)) {
                    let mut mid = 0;
                    for y in hl.min_y().max(0.0) as u32..(hl.max_y() as u32).min(img.height) {
                        for x in hl.min_x().max(0.0) as u32..(hl.max_x() as u32).min(img.width) {
                            let i = ((y * img.width + x) * 4) as usize;
                            let (r, g) = (img.data[i] as f64, img.data[i + 1] as f64);
                            if g >= 180.0 && r / g > 0.5 && r / g < 0.9 {
                                mid += 1;
                            }
                        }
                    }
                    c.check(format!("{tag}: headline tail drawn as a tx → accent gradient ({mid} blended pixels)"), mid >= 50);
                } else {
                    c.check(format!("{tag}: headline captured"), false);
                }
                for k in [Key::WnHeroSub, Key::WnFastTitle, Key::WnFastSub, Key::WnIdle, Key::WnAfterChat, Key::WnSwitch, Key::WnModelsTitle, Key::WnCloudTitle, Key::WnVoiceTitle, Key::WnTryInChat, Key::WnLater, Key::WnDemoQ, Key::WnDemoS1, Key::WnDemoFile] {
                    c.check(format!("{tag}: {} shown", k.name()), has(&host, &t(lang, k)));
                }
                let moved = t(lang, if facts.had_deepseek_key { Key::WnMoved } else { Key::WnMovedNoKey });
                let perf = host.frame_of_id("showcase-performance").unwrap();
                c.check(format!("{tag}: unobstructed metrics"), host.tooltip_at(Point::new(perf.mid_x(), perf.mid_y())).is_none());
                for key in [Key::WnTryInChat, Key::WnLater, Key::WnDemoQ, Key::WnFastTitle] {
                    check_cursor(c, &win, &t(lang, key), matches!(key, Key::WnTryInChat | Key::WnLater));
                }
                c.check(format!("{tag}: performance between lead and features"),
                    perf.min_y() > host.frame_of_text(&t(lang, Key::WnHeroSub)).unwrap().max_y() &&
                    perf.max_y() < host.frame_of_text(&t(lang, Key::WnModelsTitle)).unwrap().min_y());
                c.check(format!("{tag}: migration facts line"), has(&host, &moved));
                let freed_line = texts.iter().any(|(x, _)| x.contains("Whisper") && x.contains(if lang == AppLanguage::Ru { "148 МБ" } else { "148 MB" }));
                c.check(format!("{tag} freed={freed:?}: Whisper line {}", if freed.is_some() { "shown with the real size" } else { "hidden" }), freed_line == freed.is_some());
                c.check(format!("{tag}: chat demo final state"), texts.iter().any(|(x, _)| x.starts_with(&t(lang, Key::WnDemoA))));
                if let Some(r) = host.frame_of_text(&t(lang, Key::WnHeroSub)) {
                    win.click(Point::new(r.mid_x(), r.mid_y()));
                    win.pump(0.05);
                }
                c.check(format!("{tag}: modal"), behind.get() == 0);
                d().remove(keys::WHATSNEW_VERSION);
                win.click_text(&t(lang, Key::WnTryInChat));
                win.pump(0.05);
                c.check(format!("{tag}: «{}» → chat + version recorded", t(lang, Key::WnTryInChat)), tried.get() == 1 && d().string(keys::WHATSNEW_VERSION).as_deref() == Some(sage_core::APP_VERSION));
                d().remove(keys::WHATSNEW_VERSION);
                win.click_text(&t(lang, Key::WnLater));
                win.pump(0.05);
                c.check(format!("{tag}: «{}» closes + version recorded", t(lang, Key::WnLater)), closed.get() == 1 && d().string(keys::WHATSNEW_VERSION).is_some());
                let close_btn = host.button_frames().into_iter().filter(|r| r.size.width < 60.0 && r.min_y() < 80.0).max_by(|a, b| a.max_x().total_cmp(&b.max_x()));
                if let Some(r) = close_btn {
                    win.driver().move_to(Point::new(r.mid_x(), r.mid_y()));
                    c.check(format!("{tag}: cursor over close"), kit_ui::testing::cursor_is(Cursor::PointingHand));
                    win.click(Point::new(r.mid_x(), r.mid_y()));
                    win.pump(0.05);
                }
                c.check(format!("{tag}: × closes"), closed.get() == 2 && behind.get() == 0);
                drop(win);
                if freed.is_none() {
                    continue;
                }
                // Motion: the demo plays once and settles on exactly the Reduce Motion layout.
                let f3 = facts.clone();
                let host_m = Host::new(move || whats_new_showcase(d(), f3.clone(), true, Rc::new(|| {}), Rc::new(|| {})));
                host_m.set_color_scheme(Some(ColorScheme::Dark));
                let win_m = window(&host_m, size);
                let frames = sample(&win_m, &host_m, size, &[0.0, 0.25, 0.5, 0.8, 1.15, 1.6, 2.02, 2.11, 2.22, 2.36, 2.5, 2.8, 3.2]);
                let answer = host_m.frame_of_text(&t(lang, Key::WnDemoA)).expect("showcase answer");
                check_demo_stream(c, &tag, size, answer, &frames[6..]);
                if lang == AppLanguage::Ru && size == MIN
                    && let Some(dir) = strips
                {
                    write_sheet(dir, "wn-b-entrance", &frames);
                    for (n, f) in frames.iter().enumerate() {
                        let img = RgbaImage { width: f.w as u32, height: f.h as u32, data: f.data.clone() };
                        img.write_png(&dir.join(format!("stream-{n:02}.png"))).unwrap();
                    }
                }
                win_m.pump(0.5);
                let view = host_m.ns_view();
                display_layers(&view);
                let left = animated_layers(&view);
                c.check(format!("{tag}: demo finished, nothing animating ({left:?})"), left.is_empty());
                let reduce: Vec<(String, Rect)> = texts.iter().filter(|(x, _)| !x.is_empty()).cloned().collect();
                let after: Vec<(String, Rect)> = host_m.texts().into_iter().filter(|(x, _)| !x.is_empty()).collect();
                let same = reduce.len() == after.len()
                    && reduce.iter().zip(&after).all(|((a, r), (b, r2))| a == b && (r.min_x() - r2.min_x()).abs() < 0.5 && (r.min_y() - r2.min_y()).abs() < 0.5);
                c.check(format!("{tag}: settles on the Reduce Motion layout"), same);
                drop(win_m);
            }
        }
    }
    // 2.0.x release notes card.
    set_language(AppLanguage::Ru);
    let closed = Rc::new(Cell::new(0));
    let cl = closed.clone();
    let notes = sage_core::release_notes::announcement("## 🇷🇺 Русский\n\n- Исправлена синхронизация\n- Быстрее поиск\n\n## 🇬🇧 English\n\n- Fixed sync\n", AppLanguage::Ru);
    let host = Host::new(move || {
        let cl = cl.clone();
        release_notes_card("2.0.1", &notes, Rc::new(move || cl.set(cl.get() + 1)))
    });
    let win = window(&host, MIN);
    win.pump(0.2);
    c.check("card: title with version", has(&host, &format!("{} 2.0.1", t(AppLanguage::Ru, Key::AppWhatsNewTitle))));
    c.check("card: notes in the UI language", has(&host, "Исправлена синхронизация") && !has(&host, "Fixed sync"));
    win.click_text(&t(AppLanguage::Ru, Key::AppWhatsNewOk));
    win.pump(0.05);
    c.check("card: «Понятно» closes", closed.get() == 1);
    c.check("card: no truncation", host.truncated_texts().is_empty());
    drop(win);
}

// ── frame capture (`kit_ui::testing::capture_presentation`: the live host incl. running animations) ──

/// A word that is already lit must stay in the same pixels as later words
/// appear. Comparing only the settled and Reduce Motion layouts misses a jump
/// on the first word, or two overlapping copies in an intermediate frame.
fn check_demo_stream(c: &mut Checks, tag: &str, size: Size, answer: Rect, frames: &[Frame]) {
    let last = frames.last().unwrap();
    assert!(last.w >= size.width as usize && frames.iter().all(|f| f.w == last.w && f.h == last.h));
    let scale = last.w as f64 / size.width;
    let x_range = (answer.min_x() * scale).floor() as usize..(answer.max_x() * scale).ceil() as usize;
    let y_range = (answer.min_y() * scale).floor() as usize..(answer.max_y() * scale).ceil() as usize;
    let mut lit = vec![0usize; frames.len()];
    let mut moved = 0;
    for y in y_range {
        for x in x_range.clone() {
            let i = (y * last.w + x) * 4 + 1;
            // Compositing the change card can alter antialiased edge pixels
            // by a few 8-bit levels (e.g. 121 → 120) without moving a glyph.
            let mut brightest = 0u8;
            for (j, f) in frames.iter().enumerate() {
                let green = f.data[i];
                lit[j] += usize::from(green > 120);
                brightest = brightest.max(green);
                if brightest > 120 && brightest.saturating_sub(green) > 10 {
                    moved += 1;
                    break;
                }
            }
        }
    }
    let partial = lit.iter().any(|&n| n > 0 && n < *lit.last().unwrap());
    c.check(format!("{tag}: demo words stay in place ({lit:?} lit, {moved} moved)"), partial && moved == 0);
}

struct Frame {
    w: usize,
    h: usize,
    data: Vec<u8>,
}

/// Preserve Retina glyphs in the review frames. Keep the 1× fast path for headless checks.
fn capture(host: &Host, _size: Size) -> Frame {
    let scale = if std::env::var_os("FIRST_RUN_STRIPS").is_some() { 2.0 } else { 1.0 };
    match kit_ui::testing::capture_presentation(host, scale) {
        Ok(img) => Frame { w: img.width as usize, h: img.height as usize, data: img.data },
        Err(e) => {
            println!("     capture failed: {e}");
            Frame { w: 2, h: 2, data: vec![0; 16] }
        }
    }
}

/// Current state → `<strips>/<name>.png` when `FIRST_RUN_STRIPS` is set (visual review vs the mockups).
fn shot(host: &Host, _size: Size, name: &str) {
    if let Some(dir) = std::env::var_os("FIRST_RUN_STRIPS")
        && let Ok(img) = kit_ui::testing::capture_presentation(host, 2.0)
    {
        let _ = img.write_png(&Path::new(&dir).join(format!("{name}.png")));
    }
}

/// Frames at wall-clock times (s) after now.
fn sample(win: &TestWindow, host: &Host, size: Size, times: &[f64]) -> Vec<Frame> {
    let t0 = Instant::now();
    times
        .iter()
        .map(|&t| {
            let now = t0.elapsed().as_secs_f64();
            win.pump((t - now).max(0.004));
            capture(host, size)
        })
        .collect()
}

/// Frames left→right, 4 per row, 8 px gutters, halved.
fn write_sheet(dir: &Path, name: &str, frames: &[Frame]) {
    if frames.is_empty() {
        return;
    }
    let (fw, fh) = (frames[0].w / 2, frames[0].h / 2);
    let cols = 4;
    let rows = frames.len().div_ceil(cols);
    let g = 8;
    let (w, h) = (cols * fw + (cols + 1) * g, rows * fh + (rows + 1) * g);
    let mut data: Vec<u8> = [128u8, 128, 128, 255].repeat(w * h);
    for (n, f) in frames.iter().enumerate() {
        let (ox, oy) = (g + (n % cols) * (fw + g), g + (n / cols) * (fh + g));
        for y in 0..fh {
            for x in 0..fw {
                let mut acc = [0u32; 4];
                for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                    let i = ((y * 2 + dy) * f.w + x * 2 + dx) * 4;
                    for (ch, a) in acc.iter_mut().enumerate() {
                        *a += f.data[i + ch] as u32;
                    }
                }
                let at = ((oy + y) * w + ox + x) * 4;
                for ch in 0..4 {
                    data[at + ch] = (acc[ch] / 4) as u8;
                }
            }
        }
    }
    let img = RgbaImage { width: w as u32, height: h as u32, data };
    let path = dir.join(format!("{name}.png"));
    match img.write_png(&path) {
        Ok(()) => println!("     strip → {}", path.display()),
        Err(e) => println!("     strip {name} failed: {e}"),
    }
}

fn main() {
    install_identity();
    sage_bench::use_interactive_qos();
    let _ = SageFonts::register();
    SageTheme::apply(&sage_core::theme::ThemeState::default(), true);
    let strips = std::env::var_os("FIRST_RUN_STRIPS").map(PathBuf::from);
    if let Some(dir) = &strips {
        std::fs::create_dir_all(dir).unwrap();
    }
    let hub = start_hub(Duration::from_millis(12));
    let mut c = Checks { failures: Vec::new() };
    // `FIRST_RUN_ONLY=local,cloud,…` runs a subset (default: everything).
    let only = std::env::var("FIRST_RUN_ONLY").unwrap_or_default();
    let on = |name: &str| only.is_empty() || only.split(',').any(|s| s == name);
    if on("local") {
        local_flow(&mut c, &hub);
    }
    if on("cloud") {
        cloud_flow(&mut c, &hub);
    }
    if on("error") {
        error_flow(&mut c, &hub);
    }
    if on("intel") {
        intel_row(&mut c);
    }
    if on("picker") {
        picker(&mut c, &hub);
    }
    if on("thread") {
        conversation_transitions(&mut c, &hub);
    }
    if on("motion") {
        motion_checks(&mut c, &hub, strips.as_deref());
    }
    if on("whatsnew") {
        whats_new_checks(&mut c, strips.as_deref());
    }
    c.check("no contained panics", contained_panics() == 0);
    reset_suite();
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("sage-first-run-secrets-{}.noindex", std::process::id())));
    if c.failures.is_empty() {
        println!("first_run: all checks passed");
    } else {
        println!("first_run: {} FAILED", c.failures.len());
        for f in &c.failures {
            println!("  - {f}");
        }
        std::process::exit(1);
    }
}

//! Offscreen interaction tests of the chat panel (W12, specs/06 §13.1): every control of the header,
//! composer, confirm dock and chats rail, driven with synthesized clicks/keys/drops in a parked,
//! never-shown window (`kit_ui::testing`), on a real agent runtime with scripted `FakeProvider`s and a
//! temp vault. Main thread, `harness = false`. Perf budgets are measured with `RenderStats` and printed.
//!
//! No network (cloud endpoints point at a closed local port), no microphone (speech off), defaults in a
//! scratch suite that is deleted at the end.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use kit_cloud::{CloudClient, CloudEndpoints};
use kit_secrets::{SecretStore, SystemKeychain};
use kit_ui::events::Key as KeyCode;
use kit_ui::host::{record_render_stats, take_render_stats};
use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use sage_ai::engine::{AiEngine, EngineConfig, EngineStore};
use sage_ai::models::{ModelsConfig, ModelsService, catalog};
use sage_ai::{
    Agent, AgentConfig, Attachment, FakeProvider, FakeStep, Mention, Part, ProviderEvent, Role, Session, StaticProviders,
};
use sage_app::ui::chat::panel::{ChatHooks, ChatPanelHandle, ChatPanelModel, ChatServices, Dock, Popover, chat_panel_view};
use sage_app::ui::sidebar::vault_item_object;
use sage_core::chat_model::ChatContext;
use sage_core::localization::{AppLanguage, Key, fill, set_language, t};
use sage_core::secrets::{DEEPSEEK_KEY_ACCOUNT, Secrets};
use sage_core::test_support::{ScratchSuite, clear_suite, install_identity};
use sage_tools::{Scope, ToolRegistry};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TrashPolicy, Vault, VaultOptions};
use sage_speech::testing::{FakeHandle, FakeRecognizer, fast_timing, install_giga, tone};
use sage_speech::{FixedMicPermission, FixtureSource, SpeechBackends, SpeechPrefs, SpeechService};

const W: f64 = 1180.0;
const H: f64 = 760.0;

static SUITE: LazyLock<ScratchSuite> = LazyLock::new(|| {
    install_identity();
    let s = ScratchSuite::new("chat-panel");
    // Settings (rail open flag) and the engine store read the standard domain = this suite.
    // SAFETY: set before any other thread reads the environment (first statement of main).
    unsafe { std::env::set_var("SAGE_DEFAULTS_SUITE", s.name()) };
    s
});
/// Store a DeepSeek key before the next `Env`'s `EngineStore` is built (keys are read once at creation).
static WITH_KEY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static SECRETS: LazyLock<SecretStore> = LazyLock::new(|| {
    let id = install_identity();
    let dir = std::env::temp_dir().join(format!("sage-chat-panel-secrets-{}", std::process::id()));
    SecretStore::new(sage_core::secrets::config_for(id, dir), kit_platform::prefs::standard(), Box::new(SystemKeychain))
});

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn script(name: &str) -> Arc<FakeProvider> {
    Arc::new(FakeProvider::load(&repo_root().join("tests/fixtures/provider-scripts").join(name)).expect("provider script"))
}

/// A provider that answers every request with `text` (after `delay` per event).
fn echo(text: &'static str) -> Arc<FakeProvider> {
    Arc::new(FakeProvider::from_fn(FakeProvider::engine_ref(AiEngine::Local), FakeProvider::local_caps(), move |_, _| FakeStep::text(text)))
}

/// A slow streaming answer (stop tests).
fn slow() -> Arc<FakeProvider> {
    let events: Vec<ProviderEvent> = (0..200).map(|i| ProviderEvent::Text(format!("слово{i} "))).collect();
    Arc::new(
        FakeProvider::from_fn(FakeProvider::engine_ref(AiEngine::Local), FakeProvider::local_caps(), move |_, _| FakeStep { events: events.clone(), ..Default::default() })
            .with_delay(Duration::from_millis(20)),
    )
}

#[derive(Default)]
struct Recorded {
    toasts: Vec<(String, bool)>,
    settings: Vec<&'static str>,
    opened: Vec<String>,
    revealed: Vec<String>,
}

struct Env {
    _dir: tempfile::TempDir,
    vault: Vault,
    providers: Arc<StaticProviders>,
    engines: EngineStore,
    rec: Rc<RefCell<Recorded>>,
    location: Rc<RefCell<(RelPath, Option<RelPath>)>>,
    panel: ChatPanelHandle,
    host: Host,
    w: TestWindow,
}

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn rel(s: &str) -> RelPath {
    RelPath::new(s).unwrap()
}

impl Env {
    fn new(provider: Arc<FakeProvider>) -> Env {
        Env::with(provider, true, Env::meetings(), None)
    }

    fn meetings() -> (RelPath, Option<RelPath>) {
        (rel("Work/W/Meetings"), Some(rel("Work/W/Meetings/2026-11-04 Бюджет Q4.md")))
    }

    fn with(provider: Arc<FakeProvider>, local_installed: bool, location: (RelPath, Option<RelPath>), speech: Option<SpeechService>) -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        write(&root, "Work/W/Meetings/2026-11-04 Бюджет Q4.md", "# Бюджет Q4\n\nСогласовали 2 статьи из 3.\n");
        write(&root, "Work/W/Meetings/2026-11-12 Синк.md", "# Синк\n");
        write(&root, "Work/W/План.md", "# План\n\n#бюджет на квартал\n");
        write(&root, "Work/U/Бюджеты/Смета.md", "# Смета\n#бюджет\n");
        write(&root, "Inbox.md", "входящие\n- молоко\n");
        let vault =
            Vault::open_with(&root, VaultOptions { watch: false, trash: TrashPolicy::Dir(dir.path().join("trash")) }).expect("vault");
        assert!(vault.wait_ready(Duration::from_secs(5)), "vault snapshot");
        let index = SearchIndex::build_blocking(&vault);

        // Engines: no network (closed port), local model «installed» by the 1.x parity rule.
        let d = kit_platform::prefs::standard();
        clear_suite(SUITE.name(), d);
        let secrets = Secrets(&SECRETS);
        if WITH_KEY.load(std::sync::atomic::Ordering::SeqCst) {
            // As a key saved in Settings/onboarding leaves it (`EngineStore::set_key` stores the
            // picked model; the chip names it); the chat starts on «На Mac».
            secrets.set("sk-test", DEEPSEEK_KEY_ACCOUNT);
            d.set_string(sage_core::keys::DEEPSEEK_MODEL, "deepseek-v4-flash");
            d.set_string(sage_core::keys::AI_ENGINE, AiEngine::Local.id());
        } else {
            secrets.delete(DEEPSEEK_KEY_ACCOUNT);
        }
        let models_root = dir.path().join("models");
        if local_installed {
            d.set_string(sage_core::keys::MODEL_LLM, catalog::SWIFT_DEFAULT_ID);
            let mdir = kit_llm::hub::model_dir(&models_root, catalog::spec(catalog::SWIFT_DEFAULT_ID).unwrap().repo);
            std::fs::create_dir_all(&mdir).unwrap();
            std::fs::write(mdir.join("config.json"), "{}").unwrap();
            std::fs::write(mdir.join("model.safetensors"), "w").unwrap();
        }
        let engines = EngineStore::new(EngineConfig {
            defaults: d,
            secrets,
            client: CloudClient::with_endpoints(CloudEndpoints::under("http://127.0.0.1:9")),
            models: ModelsService::new(ModelsConfig::new(&models_root)),
        });

        let providers = StaticProviders::new(provider);
        let agent = Agent::new(AgentConfig::new(&dir.path().join("support")), ToolRegistry::standard(), providers.clone());

        let rec = Rc::new(RefCell::new(Recorded::default()));
        let location = Rc::new(RefCell::new(location));
        let hooks = ChatHooks {
            open_note: {
                let r = rec.clone();
                Rc::new(move |p| r.borrow_mut().opened.push(p.as_str().to_owned()))
            },
            reveal_in_sidebar: {
                let r = rec.clone();
                Rc::new(move |p| r.borrow_mut().revealed.push(p.as_str().to_owned()))
            },
            open_settings: {
                let r = rec.clone();
                Rc::new(move |tab| r.borrow_mut().settings.push(tab))
            },
            show_toast: {
                let r = rec.clone();
                Rc::new(move |s, e| r.borrow_mut().toasts.push((s, e)))
            },
            insert_at_cursor: Rc::new(|_| true),
            location: {
                let l = location.clone();
                Rc::new(move || l.borrow().clone())
            },
            git_commit: Rc::new(|| false),
            ..ChatHooks::default()
        };
        let panel = ChatPanelModel::new_handle(ChatServices {
            agent,
            engines: engines.clone(),
            vault: vault.clone(),
            index,
            speech,
            hooks,
        });
        let hp = panel.clone();
        let host = Host::new(move || chat_panel_view(&hp));
        let w = TestWindow::new(&host, Size { width: W, height: H });
        w.set_key_for_test(true);
        let env = Env { _dir: dir, vault, providers, engines, rec, location, panel, host, w };
        env.pump(0.05);
        env
    }

    fn pump(&self, s: f64) {
        self.w.pump(s);
    }

    fn until(&self, what: &str, cond: impl Fn(&Env) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !cond(self) {
            assert!(Instant::now() < deadline, "timed out: {what}");
            self.w.pump(0.01);
        }
        self.w.pump(0.02);
    }

    fn frame(&self, id: impl std::hash::Hash) -> Option<Rect> {
        self.host.frame_of_id(id)
    }

    fn center(r: Rect) -> Point {
        Point { x: r.origin.x + r.size.width / 2.0, y: r.origin.y + r.size.height / 2.0 }
    }

    fn click_id(&self, id: impl std::hash::Hash + std::fmt::Debug) {
        let f = self.frame(&id).unwrap_or_else(|| panic!("no view with id {id:?}"));
        self.w.click(Env::center(f));
        self.pump(0.03);
    }

    fn click_text(&self, s: &str) {
        assert!(self.w.click_text(s), "no text {s:?}");
        self.pump(0.03);
    }

    fn focus_composer(&self) {
        let f = self.frame("composer-field").expect("composer field");
        assert!(self.w.driver().focus_text_field_at(Env::center(f)), "focus composer");
        self.pump(0.02);
    }

    fn typ(&self, s: &str) {
        assert!(self.w.type_text(s), "type {s:?}");
        self.pump(0.03);
    }

    fn key(&self, k: KeyCode, m: Modifiers) {
        self.w.key(k, m);
        self.pump(0.03);
    }

    fn m(&self) -> std::cell::Ref<'_, ChatPanelModel> {
        self.panel.borrow()
    }

    fn text(&self) -> String {
        self.m().composer.value.get().text
    }

    fn messages(&self) -> Vec<(Role, String)> {
        self.m().messages.borrow().messages().map(|m| (m.role, m.text.clone())).collect()
    }

    fn wait_idle(&self) {
        self.until("turn finished", |e| !e.m().is_running());
    }

    fn send(&self, s: &str) {
        self.focus_composer();
        self.typ(s);
        self.key(KeyCode::Return, Modifiers::NONE);
        self.wait_idle();
    }

    fn has_text(&self, s: &str) -> bool {
        self.host.frame_of_text(s).is_some()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.w.set_key_for_test(false);
        self.panel.borrow_mut().dispose();
    }
}

// ---------------------------------------------------------------- tests

/// ↩ sends; ⇧↩ and ⌥↩ insert a new line (orchestrator decision, PLAN §11); the user bubble and the
/// answer appear; the composer clears; keystroke cost ≤ 2 ms main.
fn send_and_newlines() {
    let e = Env::new(echo("Готово."));
    e.focus_composer();
    e.w.driver().move_to(Env::center(e.frame("send").expect("disabled send")));
    assert!(!kit_ui::testing::cursor_is(Cursor::PointingHand), "no hand over disabled send");
    record_render_stats(true);
    e.typ("Привет");
    let keystroke = take_render_stats().iter().map(|s| s.total).max().unwrap_or_default();
    assert!(kit_ui::testing::cursor_is(Cursor::PointingHand), "send enabled under a stationary pointer");
    e.w.driver().move_to(Env::center(e.frame("composer-field").expect("input")));
    assert!(!kit_ui::testing::cursor_is(Cursor::PointingHand), "native text view owns its cursor");
    e.key(KeyCode::Return, Modifiers::SHIFT);
    assert!(e.text().contains('\n'), "⇧↩ = new line: {:?}", e.text());
    e.typ("строка");
    e.key(KeyCode::Return, Modifiers::OPTION);
    assert_eq!(e.text().matches('\n').count(), 2, "⌥↩ = new line");
    assert!(e.has_text(t(Key::ChatComposerNewlineHint)), "newline hint while typing");
    // Enter → user bubble + thinking row: main-thread cost of the key handling + the first render.
    record_render_stats(true);
    let t0 = Instant::now();
    e.w.key(KeyCode::Return, Modifiers::NONE);
    let handler = t0.elapsed();
    kit_ui::render_now();
    let first = t0.elapsed();
    let frames = take_render_stats();
    assert!(!frames.is_empty(), "Return scheduled the first render");
    println!("send: handler {:.3} ms, {} render(s)", ms(handler), frames.len());
    assert!(e.has_text("Привет\nстрока"), "the bubble is already visible on the first frame");
    e.pump(0.03);
    assert_eq!(e.text(), "", "composer cleared");
    assert!(e.m().messages.borrow().len() >= 2, "user + answer placeholder right away");
    e.wait_idle();
    let msgs = e.messages();
    assert_eq!(msgs[0], (Role::User, "Привет\nстрока\n".trim().to_owned()));
    assert_eq!(msgs[1], (Role::Assistant, "Готово.".to_owned()));
    assert!(e.m().persisted, "chat stored on the first message");
    record_render_stats(false);
    println!("perf: keystroke render {:.2} ms (budget 2), Enter→bubble {:.2} ms (budget 8)", ms(keystroke), ms(first));
    assert!(ms(keystroke) <= 2.0 * slack(), "keystroke ≤ 2 ms main");
    assert!(ms(first) <= 8.0 * slack(), "Return → first bubble ≤ 8 ms main");
}

/// Esc stops a streaming answer; ■ stops too; nothing falls back.
fn stop_with_esc_and_button() {
    let e = Env::new(slow());
    e.focus_composer();
    e.typ("Длинный ответ");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.until("streaming", |e| e.m().is_running() && e.frame("stop").is_some());
    e.pump(0.1);
    e.key(KeyCode::Escape, Modifiers::NONE);
    e.wait_idle();
    let answer = e.messages()[1].1.clone();
    assert!(!answer.is_empty() && answer.split_whitespace().count() < 200, "partial answer kept: {} words", answer.split_whitespace().count());
    // ■ button.
    e.focus_composer();
    e.typ("Ещё раз");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.until("streaming 2", |e| e.frame("stop").is_some());
    e.click_id("stop");
    e.wait_idle();
    assert!(e.frame("send").is_some(), "send button back");
}

fn vault_links() {
    use sage_app::ui::chat::transcript::OpenTarget;
    let e = Env::new(echo("OK"));
    let click = |href: &str| e.panel.borrow_mut().open_target(OpenTarget::Href(href.to_owned()), false);
    click("Work/W/Meetings/");
    click("Work/W/Meetings/2026-11-12%20Синк.md");
    click("Work/U/План.md");
    click("../Inbox.md");
    let rec = e.rec.borrow();
    assert_eq!(rec.revealed, ["Work/W/Meetings"]);
    assert_eq!(rec.opened, ["Work/W/Meetings/2026-11-12 Синк.md"]);
    assert_eq!(rec.toasts.len(), 2);
}

/// ↑ in an empty composer edits the last user message; sending replaces it and later turns.
fn edit_last_with_up() {
    let e = Env::new(echo("Ответ."));
    e.send("Первый вопрос");
    e.send("Второй вопрос");
    assert_eq!(e.messages().len(), 4);
    e.focus_composer();
    e.key(KeyCode::UpArrow, Modifiers::NONE);
    assert_eq!(e.text(), "Второй вопрос", "↑ puts the last message into the composer");
    assert!(e.m().editing.is_some());
    assert!(e.frame("cancel-edit").is_some(), "edit banner");
    e.typ(" (исправлено)");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.wait_idle();
    let msgs = e.messages();
    assert_eq!(msgs.len(), 4, "the edited turn replaced the old one: {msgs:?}");
    assert_eq!(msgs[2].1, "Второй вопрос (исправлено)");
    // ✎ then Esc cancels.
    e.focus_composer();
    e.key(KeyCode::UpArrow, Modifiers::NONE);
    e.key(KeyCode::Escape, Modifiers::NONE);
    assert!(e.m().editing.is_none() && e.text().is_empty(), "Esc cancels editing");
}

/// The scope chip lives in the composer, follows the open note's folder, × = whole vault in one click.
fn scope_chip() {
    let e = Env::new(echo("ok"));
    assert_eq!(e.m().scope, Scope::Folder(rel("Work/W/Meetings")));
    let chip = e.frame("scope-chip").expect("scope chip");
    let composer = e.frame("composer").expect("composer");
    let header = e.frame("chat-header").expect("header");
    assert!(chip.origin.y >= composer.origin.y && chip.origin.y + chip.size.height <= composer.origin.y + composer.size.height, "chip inside the composer");
    assert!(chip.origin.y > header.origin.y + header.size.height, "no scope chip in the header");
    assert!(e.has_text("Work/W/Meetings"));
    // Follows the location.
    *e.location.borrow_mut() = (rel("Work/U/Бюджеты"), None);
    e.panel.borrow_mut().location_changed();
    e.pump(0.03);
    assert_eq!(e.m().scope, Scope::Folder(rel("Work/U/Бюджеты")));
    // × → whole vault, one click.
    let chip = e.frame("scope-chip").unwrap();
    // × sits at the trailing end of the chip.
    e.w.click(Point { x: chip.origin.x + chip.size.width - 10.0, y: chip.origin.y + chip.size.height / 2.0 });
    e.pump(0.03);
    assert_eq!(e.m().scope, Scope::Vault, "× = whole vault");
    assert!(e.has_text(t(Key::ChatCtxVault)));
    // Picked scope no longer follows; picker sets a folder.
    *e.location.borrow_mut() = (rel("Work/W"), None);
    e.panel.borrow_mut().location_changed();
    assert_eq!(e.m().scope, Scope::Vault, "explicit scope is kept");
    let ws = e.m().workspace();
    assert_eq!(ws.scope, Scope::Vault);
    assert_eq!(ws.cwd, rel("Work/W"), "whole-vault search still knows the current folder");
    e.click_id("scope-chip");
    e.until("scope picker", |e| e.frame("scope-picker").is_some());
    e.click_text("Meetings");
    assert_eq!(e.m().scope, Scope::Folder(rel("Work/W/Meetings")));
    // Stored per chat.
    e.send("что тут?");
    let id = e.m().session;
    let meta = e.m().services().agent.sessions().meta(id).unwrap();
    assert!(matches!(meta.context, ChatContext::Folder { ref name, .. } if name == "Meetings"), "{:?}", meta.context);
}

/// @-popover keyboard flow: results ≤ 30 ms, ↓/↩ inserts an atomic pill, ⌫ deletes it whole; Esc closes.
fn mention_flow() {
    let e = Env::new(echo("ok"));
    e.focus_composer();
    e.typ("Сравни с ");
    assert!(e.w.type_text("@бюд"));
    let t0 = Instant::now();
    while !matches!(&e.m().popover, Some(Popover::Mention { results, .. }) if !results.is_empty()) {
        assert!(t0.elapsed() < Duration::from_secs(10), "mention results");
        e.w.pump(0.001);
    }
    let latency = t0.elapsed();
    e.pump(0.02);
    assert!(e.frame("mention-popover").is_some(), "popover shown");
    // Concept B: the typed `@бюд` is styled like a pill while its popover is open.
    let at = "Сравни с ".encode_utf16().count();
    assert_eq!(e.m().controller().styled_query(), Some(at..at + "@бюд".encode_utf16().count()), "@query styled");
    let (card, at_rect) = (e.frame("mention-popover").unwrap(), e.m().controller().query_rect('@').expect("query rect"));
    assert!((card.origin.x - (at_rect.origin.x - 8.0)).abs() < 1.0, "card {card:?} hangs 8 pt left of the @ {at_rect:?}");
    let (notes, folders, tags) = match &e.m().popover {
        Some(Popover::Mention { results, .. }) => (results.notes.len(), results.folders.len(), results.tags.len()),
        _ => unreachable!(),
    };
    assert!(notes >= 1 && folders >= 1 && tags >= 1, "notes {notes}, folders {folders}, tags {tags}");
    e.key(KeyCode::DownArrow, Modifiers::NONE);
    assert!(matches!(e.m().popover, Some(Popover::Mention { selected: 1, .. })));
    e.key(KeyCode::UpArrow, Modifiers::NONE);
    e.key(KeyCode::Return, Modifiers::NONE);
    let v = e.m().composer.value.get();
    assert_eq!(v.tokens.len(), 1, "pill inserted: {v:?}");
    assert!(e.m().popover.is_none(), "popover closed");
    assert_eq!(e.m().controller().styled_query(), None, "query styling gone with the pill");
    assert!(!v.text.contains("@бюд"), "query replaced");
    // ⌫ ⌫: the space, then the whole pill.
    e.key(KeyCode::Delete, Modifiers::NONE);
    e.key(KeyCode::Delete, Modifiers::NONE);
    let v = e.m().composer.value.get();
    assert!(v.tokens.is_empty(), "token deleted atomically: {v:?}");
    assert_eq!(v.text, "Сравни с ");
    // Esc closes the popover; sending carries the mention as an attachment.
    e.typ("@План");
    e.until("results", |e| matches!(&e.m().popover, Some(Popover::Mention { results, .. }) if !results.is_empty()));
    e.key(KeyCode::Escape, Modifiers::NONE);
    assert!(e.m().popover.is_none(), "Esc closes the popover");
    e.typ("x");
    e.until("results again", |e| e.m().popover.is_none() || matches!(&e.m().popover, Some(Popover::Mention { .. })));
    let mut v = e.m().composer.value.get();
    v.text = "Сравни с ".into();
    e.m().composer.value.set(v);
    e.pump(0.03);
    e.typ("@План");
    e.until("results 3", |e| matches!(&e.m().popover, Some(Popover::Mention { results, .. }) if !results.is_empty()));
    e.key(KeyCode::Tab, Modifiers::NONE);
    e.key(KeyCode::Return, Modifiers::NONE);
    e.wait_idle();
    let s = e.m().services().agent.sessions().load_arc(e.m().session).unwrap();
    let user = s.messages.iter().find(|m| m.role == Role::User).unwrap();
    assert!(
        user.attachments.iter().any(|a| matches!(a, Attachment::Mention { mention: Mention::Note(p) } if p.as_str() == "Work/W/План.md")),
        "mention sent as attachment: {:?}",
        user.attachments
    );
    println!("perf: @-results {:.1} ms after keystroke (budget 30)", ms(latency));
}

/// Slash menu: `/` opens it, typing filters, ↩ runs; `/найти`, `/модель`, `/область`, `/новая`.
fn slash_commands() {
    let e = Env::new(echo("Нашёл."));
    e.focus_composer();
    e.typ("/");
    e.until("slash menu", |e| e.frame("slash-menu").is_some());
    assert!(matches!(&e.m().popover, Some(Popover::Slash { items, .. }) if items.len() == 9));
    e.typ("мод");
    e.key(KeyCode::Return, Modifiers::NONE);
    assert!(e.m().model_menu_open.get(), "/модель opens the model menu");
    e.key(KeyCode::Escape, Modifiers::NONE);
    assert!(!e.m().model_menu_open.get(), "Esc closes it");
    e.focus_composer();
    e.typ("/обл");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.until("scope picker", |e| e.frame("scope-picker").is_some());
    e.key(KeyCode::Escape, Modifiers::NONE);
    // Argument command: «/найти » then a query, ↩ sends the search prompt.
    e.focus_composer();
    e.typ("/най");
    e.key(KeyCode::Return, Modifiers::NONE);
    assert_eq!(e.text(), "/найти ");
    e.typ("бюджет");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.wait_idle();
    assert!(e.messages()[0].1.contains("бюджет"), "find prompt sent: {:?}", e.messages());
    let before = e.m().session;
    e.focus_composer();
    e.typ("/новая");
    e.key(KeyCode::Return, Modifiers::NONE);
    assert_ne!(e.m().session, before, "/новая starts a new chat");
    assert!(e.m().messages.borrow().is_empty());
    // `/кратко` sends the summary prompt for the open note with a note mention.
    e.focus_composer();
    e.typ("/кратко");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.wait_idle();
    assert!(e.messages()[0].1.contains("Бюджет Q4"), "{:?}", e.messages());
    // `/заметка` → a note from the last answer (journaled through the tool layer).
    e.focus_composer();
    e.typ("/заметка");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.until("note created toast", |e| e.rec.borrow().toasts.iter().any(|(s, err)| !err && s == t(Key::ChatSlashNoteCreated)));
}

/// Sidebar rows dropped on the chat become pills; files outside the vault → toast.
fn drop_rows() {
    let e = Env::new(echo("ok"));
    let root = e.vault.root().to_path_buf();
    let payload = DragPayload::new(vec![
        DragItem::object(vault_item_object(&root, &rel("Work/W/План.md"), false)).with_file(root.join("Work/W/План.md")),
        DragItem::object(vault_item_object(&root, &rel("Work/U"), true)).with_file(root.join("Work/U")),
    ]);
    let target = Env::center(e.frame("chat-panel").unwrap());
    assert!(e.w.driver().drop_payload(target, &payload), "drop accepted");
    e.pump(0.03);
    let atts = e.m().composer.attachments.clone();
    assert_eq!(atts.len(), 2, "{atts:?}");
    assert!(e.has_text("План") && e.has_text("U"), "pills shown");
    // Finder: a vault note by file URL works, an outside file is refused with the spec toast.
    let outside = tempfile::NamedTempFile::new().unwrap();
    let payload = DragPayload::new(vec![DragItem::file(root.join("Inbox.md")), DragItem::file(outside.path())]);
    assert!(e.w.driver().drop_payload(target, &payload));
    e.pump(0.03);
    assert_eq!(e.m().composer.attachments.len(), 3);
    assert!(e.rec.borrow().toasts.iter().any(|(s, err)| *err && s == t(Key::ChatDropOutside)));
    // Pill × removes it.
    let n = e.m().composer.attachments.len();
    e.panel.borrow_mut().remove_attachment(0);
    assert_eq!(e.m().composer.attachments.len(), n - 1);
}

/// ⌘L from the editor → quote pill in the context strip, sent once with the next message.
fn quote_from_editor() {
    let e = Env::new(echo("ok"));
    e.panel.borrow_mut().ask_about_selection(rel("Work/W/План.md"), (12, 18), "строки".into());
    e.pump(0.03);
    assert!(e.has_text(&sage_core::localization::fill(t(Key::ChatQuoteSelection), &[("title", "План"), ("a", "12"), ("b", "18")])));
    assert!(e.m().composer_focus.get(), "focus in the composer");
    e.send("Что тут?");
    assert!(e.m().composer.attachments.is_empty(), "quote goes out once");
    let s = e.m().services().agent.sessions().load_arc(e.m().session).unwrap();
    assert!(s.messages[0].attachments.iter().any(|a| matches!(a, Attachment::Quote { lines: (12, 18), .. })));
}

/// `ConfirmDock` above the input on `ConfirmRequired`; stays put while the transcript scrolls; approve /
/// cancel / Esc resolve it; show/hide ≤ 8 ms main.
fn confirm_dock() {
    let e = Env::new(script("delete-confirm.json"));
    e.focus_composer();
    e.typ("удали Inbox");
    record_render_stats(true);
    e.key(KeyCode::Return, Modifiers::NONE);
    e.until("dock", |e| matches!(e.m().dock, Some(Dock::Confirm { .. })));
    let show = take_render_stats().iter().map(|s| s.total).max().expect("the dock was rendered");
    let dock = e.frame("dock-approve").map(|_| ()).and_then(|_| {
        let id = match &e.m().dock {
            Some(Dock::Confirm { id, .. }) => id.clone(),
            _ => unreachable!(),
        };
        e.frame(("dock-confirm", id))
    });
    let dock = dock.expect("dock frame");
    let composer = e.frame("composer").unwrap();
    assert!(dock.origin.y + dock.size.height <= composer.origin.y + 0.5, "dock above the composer");
    assert!(e.has_text("Inbox.md"), "exact path listed");
    // Scroll the transcript: the dock does not move.
    let tr = e.frame(("transcript", e.m().session.to_string())).unwrap();
    e.w.driver().scroll(Env::center(tr), 0.0, -300.0);
    e.pump(0.05);
    let id = match &e.m().dock {
        Some(Dock::Confirm { id, .. }) => id.clone(),
        _ => unreachable!(),
    };
    assert_eq!(e.frame(("dock-confirm", id)).unwrap(), dock, "dock pinned");
    // Concept B `agent`: while it waits, send shows dimmed (no ■); a draft may be typed, but
    // neither ↩ nor a click on send sends it.
    assert!(e.frame("stop").is_none() && e.frame("send").is_some(), "send (dimmed), not stop");
    let before = e.messages().len();
    e.focus_composer();
    e.typ("черновик");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.click_id("send");
    assert_eq!((e.messages().len(), e.text().as_str()), (before, "черновик"), "draft kept, nothing sent");
    assert!(matches!(e.m().dock, Some(Dock::Confirm { .. })), "still waiting");
    // Esc = Отмена.
    record_render_stats(true);
    e.key(KeyCode::Escape, Modifiers::NONE);
    e.wait_idle();
    let hide = take_render_stats().iter().map(|s| s.total).max().expect("the dock was dismissed");
    record_render_stats(false);
    assert!(e.m().dock.is_none());
    e.panel.borrow_mut().composer.clear();
    assert!(e.vault.root().join("Inbox.md").exists(), "nothing deleted after cancel");
    let last = e.m().messages.borrow().last_answer().cloned().unwrap();
    assert!(last.parts.iter().any(|p| matches!(p, Part::Confirm { state: sage_ai::ConfirmState::Cancelled, .. })));
    println!("perf: dock show {:.2} ms / hide {:.2} ms main (budget 8)", ms(show), ms(hide));
    assert!(ms(show) <= 8.0 * slack() && ms(hide) <= 8.0 * slack());

    // Approve via the button.
    e.providers.set_current(script("delete-confirm.json"));
    e.focus_composer();
    e.typ("удали Inbox");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.until("dock 2", |e| e.frame("dock-approve").is_some());
    e.click_id("dock-approve");
    e.wait_idle();
    assert!(!e.vault.root().join("Inbox.md").exists(), "deleted after approval");
}

/// The header segmented switch is one click and applies to the next request.
fn engine_switch() {
    WITH_KEY.store(true, std::sync::atomic::Ordering::SeqCst);
    let e = Env::new(echo("ok"));
    WITH_KEY.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(e.engines.snapshot().selected, AiEngine::Local);
    assert!(e.frame("engine-segmented").is_some() && e.frame("model-chip").is_some(), "switcher always visible");
    e.click_text("DeepSeek");
    e.until("engine switched", |e| e.engines.snapshot().selected == AiEngine::DeepSeek);
    assert!(e.has_text("deepseek-v4-flash"), "the chip names the stored model");
    // Auto model («по умолчанию»), nothing listed yet this session: the panel lists the models so
    // the chip can name the one that answers (the closed test port makes the listing fail).
    sage_core::settings::Settings.set_deepseek_model("");
    e.until("models listed", |e| e.engines.snapshot().deepseek.list_error.is_some());
    e.click_text(t(Key::EngineLocal));
    e.until("engine back", |e| e.engines.snapshot().selected == AiEngine::Local);
}

/// «Думать дольше» chip: hidden for На Mac, shown for a cloud engine with a key, toggles the store.
fn think_longer_chip() {
    let e = Env::new(echo("ok"));
    assert!(e.frame(("think-longer", false)).is_none() && e.frame(("think-longer", true)).is_none(), "hidden for На Mac");
    drop(e);
    WITH_KEY.store(true, std::sync::atomic::Ordering::SeqCst);
    let e = Env::new(echo("ok"));
    WITH_KEY.store(false, std::sync::atomic::Ordering::SeqCst);
    e.engines.select(AiEngine::DeepSeek);
    e.until("chip shown", |e| e.frame(("think-longer", false)).is_some());
    e.click_id(("think-longer", false));
    e.until("think longer on", |e| e.engines.snapshot().think_longer);
    assert!(e.frame(("think-longer", true)).is_some());
    e.click_id(("think-longer", true));
    e.until("off", |e| !e.engines.snapshot().think_longer);
    e.engines.select(AiEngine::Local);
    Secrets(&SECRETS).delete(DEEPSEEK_KEY_ACCOUNT);
}

/// Context ring shows the usage of the chat and turns red at ≥ 80 %; `/сжать` runs a compaction turn.
fn context_ring() {
    let e = Env::new(echo("Ответ."));
    e.send("Вопрос");
    e.until("usage known", |e| e.m().context_usage.limit > 0);
    let pct = (e.m().usage_fraction() * 100.0).round() as i64;
    assert!(e.has_text(&format!("{pct} %")), "ring shows {pct} %");
    e.panel.borrow_mut().context_usage = sage_ai::ContextUsage { used: 85, limit: 100 };
    kit_ui::invalidate();
    e.pump(0.03);
    assert!(e.has_text("85 %"));
    assert!(e.m().usage_tooltip().contains("85"));
    e.panel.borrow_mut().run_slash(sage_app::ui::chat::slash::SlashCommand::Compact);
    e.wait_idle();
}

/// Rail: toggle (⇧⌘H), search, rename, pin, delete with confirm; chat switch ≤ 8 ms main.
fn rail() {
    let e = Env::new(echo("Ответ."));
    e.send("Бюджет на квартал");
    let first = e.m().session;
    e.panel.borrow_mut().new_chat();
    e.send("Идеи для статьи");
    let second = e.m().session;
    if !e.m().rail.open {
        e.key(KeyCode::Return, Modifiers::NONE); // no-op key to settle focus
        e.w.key('h', Modifiers(Modifiers::COMMAND.0 | Modifiers::SHIFT.0));
        e.pump(0.05);
    }
    assert!(e.m().rail.open, "⇧⌘H opens the rail");
    assert!(e.frame("rail").is_some());
    assert!(e.has_text("Бюджет на квартал") && e.has_text("Идеи для статьи"));
    assert!(e.has_text(&t(Key::ChatHistToday).to_uppercase()) || e.has_text(t(Key::ChatHistToday)), "«Сегодня» section");
    // Active row + switch.
    record_render_stats(true);
    e.click_text("Бюджет на квартал");
    let switch = take_render_stats().iter().map(|s| s.total).max().unwrap_or_default();
    record_render_stats(false);
    e.until("switched", |e| e.m().session == first && e.messages().len() == 2);
    // Pin via hover action.
    let row = e.host.frame_of_text("Идеи для статьи").expect("row");
    e.w.driver().move_to(Env::center(row));
    e.pump(0.05);
    assert_eq!(e.m().rail_hover, Some(second), "hover shows the row actions");
    e.panel.borrow_mut().toggle_pin(second);
    e.until("pinned", |e| e.m().services().agent.sessions().meta(second).is_some_and(|m| m.pinned));
    e.pump(0.05);
    assert!(e.has_text(&t(Key::ChatRailPinned).to_uppercase()) || e.has_text(t(Key::ChatRailPinned)), "«Закреплённые» section");
    // Rename inline.
    e.panel.borrow_mut().begin_rename(second);
    e.pump(0.05);
    e.m().rename_text.set("Статья: идеи".into());
    e.panel.borrow_mut().commit_rename();
    e.pump(0.05);
    assert_eq!(e.m().services().agent.sessions().meta(second).unwrap().title, "Статья: идеи");
    // Search (title + message text, worker). The placeholder is a palette Text (tx3, follows a
    // dark/light switch), hidden while a query is typed.
    assert!(e.has_text(t(Key::ChatRailSearch)), "search placeholder");
    e.m().rail.query.set("бюдж".into());
    e.until("search filtered", |e| e.m().rail.hits.is_some());
    assert_eq!(e.m().rail_rows().len(), 1);
    assert!(!e.has_text(t(Key::ChatRailSearch)), "placeholder hidden while searching");
    e.m().rail.query.set(String::new());
    e.pump(0.05);
    assert!(e.has_text(t(Key::ChatRailSearch)), "placeholder back");
    // Delete asks in the dock first. Rows moved under the resting pointer (pin re-sectioned the
    // list), so leave the rail first like a real pointer would, then hover the row.
    let rail = e.frame("rail").unwrap();
    e.w.driver().move_to(Point { x: rail.origin.x + rail.size.width + 200.0, y: rail.origin.y + 200.0 });
    e.pump(0.03);
    let inside_rail = |r: &Rect| r.origin.x >= rail.origin.x && r.origin.x < rail.origin.x + rail.size.width && r.origin.y >= rail.origin.y && r.origin.y < rail.origin.y + rail.size.height;
    let row = e.host.frames_of_text("Бюджет на квартал").into_iter().find(inside_rail).expect("row in the rail (not the header title)");
    e.w.driver().move_to(Env::center(row));
    e.pump(0.05);
    assert_eq!(e.m().rail_hover, Some(first));
    e.panel.borrow_mut().request_delete(first);
    e.pump(0.03);
    assert!(matches!(e.m().dock, Some(Dock::DeleteChat { .. })), "delete asks");
    assert!(e.m().services().agent.sessions().meta(first).is_some(), "not deleted yet");
    e.click_id("dock-approve");
    e.until("deleted", |e| e.m().services().agent.sessions().meta(first).is_none());
    assert!(!e.m().persisted || e.m().session != first, "deleted visible chat → new chat");
    // ☰ closes.
    e.click_id("rail-toggle");
    assert!(!e.m().rail.open);
    println!("perf: chat switch {:.2} ms main (budget 8)", ms(switch));
    assert!(ms(switch) <= 8.0 * slack());
}

/// Rail with 500 chats: scrolling renders stay cheap (lazy rows).
fn rail_500() {
    let e = Env::new(echo("ok"));
    let store = e.m().services().agent.sessions().clone();
    let root = e.vault.root().to_path_buf();
    for i in 0..500 {
        let mut s = Session::new(Some(root.to_string_lossy().into_owned()), ChatContext::Vault);
        s.title = format!("Чат {i}");
        s.messages.push(sage_ai::Message::user(format!("вопрос {i}"), Vec::new()));
        s.updated_at = chrono::Utc::now() - chrono::Duration::hours(i);
        store.insert(s);
    }
    e.pump(0.1);
    if !e.m().rail.open {
        e.panel.borrow_mut().toggle_rail();
    }
    e.pump(0.1);
    let n = e.m().rail_rows().len();
    assert!(n >= 500, "rail rows {n}");
    let list = e.frame("rail").unwrap();
    let p = Point { x: list.origin.x + 100.0, y: list.origin.y + 300.0 };
    record_render_stats(true);
    let mut worst = Duration::ZERO;
    for _ in 0..40 {
        e.w.driver().scroll(p, 0.0, 120.0);
        e.host.render_now();
        worst = worst.max(take_render_stats().iter().map(|s| s.total).max().unwrap_or_default());
    }
    record_render_stats(false);
    println!("perf: rail 500 chats, worst scroll render {:.2} ms (120 Hz frame = 8.3)", ms(worst));
    assert!(ms(worst) <= 8.3 * slack());
    e.panel.borrow_mut().toggle_rail();
}

/// Per-vault isolation and the 1.x per-context «✦ ask».
fn per_vault_and_context() {
    let e = Env::new(echo("ok"));
    e.send("в хранилище A");
    let a = e.m().session;
    // Per-context ask: same folder → the same chat; another → a new chat with that scope.
    let ctx = sage_app::ui::chat::panel::scope_to_context(&e.vault, &Scope::Folder(rel("Work/W/Meetings")));
    e.panel.borrow_mut().open_for_scope(ctx.clone());
    e.pump(0.05);
    assert_eq!(e.m().session, a, "existing chat with that scope");
    let other = sage_app::ui::chat::panel::scope_to_context(&e.vault, &Scope::Folder(rel("Work/U")));
    e.panel.borrow_mut().open_for_scope(other);
    assert!(!e.m().persisted && e.m().scope == Scope::Folder(rel("Work/U")), "new chat with that scope");
    // Another vault: its own (empty) rail.
    let dir2 = tempfile::tempdir().unwrap();
    write(dir2.path(), "Другое.md", "x");
    let v2 = Vault::open_with(dir2.path(), VaultOptions { watch: false, trash: TrashPolicy::Dir(dir2.path().join(".t")) }).unwrap();
    assert!(v2.wait_ready(Duration::from_secs(5)));
    let i2 = SearchIndex::build_blocking(&v2);
    e.panel.borrow_mut().set_vault(v2, i2);
    e.pump(0.05);
    assert!(e.m().rail.metas.is_empty(), "no chats of vault A in vault B");
    let i1 = SearchIndex::build_blocking(&e.vault);
    e.panel.borrow_mut().set_vault(e.vault.clone(), i1);
    assert!(e.m().rail.metas.iter().any(|m| m.id == a), "vault A chats back");
}

/// No engine at all → the setup card replaces the composer; its buttons open Settings › AI.
fn setup_card() {
    let e = Env::with(echo("ok"), false, (RelPath::root(), None), None);
    e.until("setup card", |e| e.frame("setup-card").is_some());
    assert!(e.frame("composer").is_none(), "composer replaced");
    e.click_id("setup-download");
    e.click_id("setup-cloud");
    assert_eq!(e.rec.borrow().settings, vec!["ai", "ai"]);
}

/// Regenerate after an answer that changed notes asks «Отменить изменения прошлого ответа?» first;
/// «Оставить» keeps the edit, «Отменить изменения» restores the note bytes before the new answer.
fn regenerate_asks_about_changes() {
    const BEFORE: &str = "входящие\n- молоко\n";
    for undo in [false, true] {
        let e = Env::new(script("edit-note.json"));
        let inbox = e.vault.root().join("Inbox.md");
        e.send("поправь список покупок");
        let changed = e.m().messages.borrow().last_answer().map(|m| m.applied_changes().count()).unwrap_or(0);
        assert_eq!(changed, 1, "edit-note applied one change");
        assert_eq!(std::fs::read_to_string(&inbox).unwrap(), "входящие\n- молоко 2 л\n", "note edited");
        e.providers.set_current(echo("Заново."));
        e.panel.borrow_mut().regenerate(None);
        e.pump(0.03);
        assert!(matches!(e.m().dock, Some(Dock::UndoPrevious { notes: 1, .. })), "asks first");
        assert_eq!(e.m().messages.borrow().last_answer().map(|m| m.text.clone()).unwrap_or_default(), "Готово: поправил строку в [Inbox](Inbox.md).", "nothing regenerated before the answer");
        e.click_id(if undo { "dock-undo" } else { "dock-keep" });
        e.until("regenerated", |e| e.m().dock.is_none() && !e.m().is_running() && e.messages().last().is_some_and(|m| m.1 == "Заново."));
        let now = std::fs::read_to_string(&inbox).unwrap();
        if undo {
            assert_eq!(now, BEFORE, "«Отменить изменения» restores the bytes");
        } else {
            assert_eq!(now, "входящие\n- молоко 2 л\n", "«Оставить» keeps the edit");
        }
        assert_eq!(e.messages().len(), 2, "the old answer is replaced: {:?}", e.messages());
    }
}

/// 🎙 in the composer with a scripted recognizer (no microphone, no prompt): the overlay replaces the
/// composer, live text shows, ↩ = ✓ sends «draft + dictation» as a chat message; Esc restores the draft.
fn voice_in_composer() {
    let models = tempfile::tempdir().unwrap();
    install_giga(models.path()).unwrap();
    // Speech prefs need an `Arc<Defaults>`: a unique suite removed by a guard even on panic.
    struct Suite(String, Arc<kit_platform::prefs::Defaults>);
    impl Drop for Suite {
        fn drop(&mut self) {
            clear_suite(&self.0, &self.1);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let name = format!("dev.kslive.sage.tests.chat-panel-voice.{}-{nanos}", std::process::id());
    let suite = Suite(name.clone(), Arc::new(kit_platform::prefs::Defaults::suite(&name).unwrap()));
    let defaults = suite.1.clone();
    sage_core::settings::SettingsOn::new(&defaults).set_speech_model(sage_speech::catalog::KitCatalog::GIGAAM_ID);
    let mut rec = FakeRecognizer::new(false);
    rec.live_decode = "привет мир".into();
    *rec.final_result.lock().unwrap() = Ok("привет мир".into());
    let rec = Arc::new(rec);
    let speech = SpeechService::with_backends(
        sage_speech::asr_config(models.path(), true),
        SpeechPrefs::Suite(defaults.clone()),
        SpeechBackends {
            recognizer: Some(Arc::new(FakeHandle(rec.clone()))),
            audio: {
                let samples = tone(4.0, 0.2);
                Arc::new(move || Box::new(FixtureSource::new(samples.clone(), 320, Some(Duration::from_millis(1)))) as Box<dyn sage_speech::AudioSource>)
            },
            permission: Arc::new(FixedMicPermission { authorized: true, grant: true }),
            timing: fast_timing(),
        },
    );
    let e = Env::with(echo("Слышу."), true, Env::meetings(), Some(speech));
    e.until("mic shown", |e| e.frame("mic").is_some());
    e.focus_composer();
    e.typ("заметка");
    e.click_id("mic");
    e.until("overlay", |e| e.m().voice_active() && e.frame("composer-field").is_none());
    e.until("live text", |e| e.has_text("привет мир"));
    e.key(KeyCode::Return, Modifiers::NONE);
    e.until("sent", |e| !e.m().voice_active() && e.messages().len() >= 2 && !e.m().is_running());
    assert_eq!(e.messages()[0], (Role::User, "заметка привет мир".to_owned()), "draft + dictation sent");
    assert_eq!(e.messages()[1], (Role::Assistant, "Слышу.".to_owned()));
    assert_eq!(e.text(), "", "composer cleared");
    assert!(rec.calls().iter().any(|c| c.starts_with("decode-final")), "final pass ran: {:?}", rec.calls());

    // Esc cancels: the draft comes back, nothing is sent, no final pass.
    let finals = rec.calls().iter().filter(|c| c.starts_with("decode-final")).count();
    e.focus_composer();
    e.typ("черновик");
    e.click_id("mic");
    e.until("overlay 2", |e| e.m().voice_active());
    e.pump(0.1);
    e.key(KeyCode::Escape, Modifiers::NONE);
    e.until("overlay closed", |e| !e.m().voice_active() && e.frame("composer-field").is_some());
    e.pump(0.2);
    assert_eq!(e.text(), "черновик", "Esc restores the draft");
    assert_eq!(e.messages().len(), 2, "nothing sent on Esc");
    assert_eq!(rec.calls().iter().filter(|c| c.starts_with("decode-final")).count(), finals, "no final pass on cancel");
    drop(e);
    drop(suite);
}

/// Cloud error → error card with «Ответить локально» → the same question re-runs on the local engine
/// (a FakeProvider as local); the failed answer is replaced and its header says «локально вместо GLM».
fn answer_locally_after_cloud_error() {
    let e = Env::new(script("cloud-timeout.json"));
    let local = echo("Локальный ответ.");
    e.providers.set_local(Some(local.clone()));
    // A summary needs the selected local model. Literal directory listings can now be
    // answered directly by the vault, without a second transcription of every path.
    let question = "Что в папке Work/W/Meetings? Кратко опиши содержимое.";
    e.send(question);
    let failed = e.m().messages.borrow().last_answer().cloned().expect("answer");
    assert!(failed.parts.iter().any(|p| matches!(p, Part::Error { .. })), "cloud error recorded: {:?}", failed.parts);
    e.until("error card", |e| e.has_text(t(Key::ChatErrorAnswerLocally)));
    e.click_text(t(Key::ChatErrorAnswerLocally));
    e.until("local answer", |e| !e.m().is_running() && e.messages().last().is_some_and(|m| m.1 == "Локальный ответ."));
    assert_eq!(e.messages().len(), 2, "the failed answer is replaced: {:?}", e.messages());
    let req = local.requests();
    assert_eq!(req.len(), 1, "one local request");
    assert!(
        req[0].messages.iter().any(|m| m.role == sage_ai::MsgRole::User && m.content.contains(question)),
        "the same question went to the local engine"
    );
    let answer = e.m().messages.borrow().last_answer().cloned().unwrap();
    assert_eq!(answer.instead_of.as_ref().map(|i| i.engine), Some(AiEngine::Glm), "instead_of = GLM");
    let header = sage_app::ui::chat::cards::header_engine_text(&answer, false, "");
    assert!(header.contains(&fill(t(Key::ChatAnswerInsteadOf), &[("engine", "GLM")])), "header {header:?}");
    assert!(e.has_text(&header), "header shown: {header:?}");
    let stored = e.m().services().agent.sessions().load_arc(e.m().session).unwrap();
    assert_eq!(stored.messages.len(), 2, "persisted without the failed answer");
    assert!(stored.messages[1].instead_of.is_some());
}

/// Rail and dock slide `SageMotion.smooth` (0.2 s ease-in-out, specs/06 §11): Core Animation runs
/// the slide and it is gone after ~0.2 s; with Reduce Motion nothing animates (no slide, no fade).
fn rail_and_dock_motion() {
    let e = Env::new(echo("Ответ."));
    e.send("Вопрос");
    e.key(KeyCode::Escape, Modifiers::NONE); // unfocus: no blinking caret animation
    e.pump(0.6); // answer fade-in done
    if e.m().rail.open {
        e.panel.borrow_mut().toggle_rail();
        e.pump(0.5);
    }
    let view = e.host.ns_view();
    let animated = || kit_ui::testing::animated_layers(&view);
    assert!(animated().is_empty(), "idle before the checks: {:?}", animated());
    // Seconds of the slide started by `f`: the latest end (`beginTime + duration`) of the animations
    // it attached, from the trigger. CA detaches a finished animation only at a later commit, so a
    // pure insertion (dock show: nothing commits at its end) stays listed long after it is over.
    // After the end nothing may still run or start (a chained second animation ends later).
    let slide = |f: &dyn Fn()| -> (usize, f64, Vec<String>) {
        let start = media_time();
        f();
        e.host.render_now();
        let layers = animated();
        // Running animations only (a finished one may still be attached, see above).
        let ends: Vec<f64> = animation_ends(&view).into_iter().filter(|t| *t > start).collect();
        let (n, end) = (ends.len(), ends.into_iter().fold(start, f64::max));
        while media_time() < end + 0.05 {
            assert!(media_time() - start < 2.0, "animation never ends: {:?}", animated());
            e.w.pump(0.005);
        }
        let later: Vec<f64> = animation_ends(&view).into_iter().filter(|t| *t > end + 1e-3).map(|t| t - start).collect();
        assert!(later.is_empty(), "animations after the slide ({:.3} s), ending at {later:?} s: {:?}", end - start, animated());
        (n, end - start, layers)
    };
    let session = e.m().session;
    let cases: [(&str, &dyn Fn()); 4] = [
        ("rail open", &|| e.panel.borrow_mut().toggle_rail()),
        ("rail close", &|| e.panel.borrow_mut().toggle_rail()),
        ("dock show", &|| e.panel.borrow_mut().request_delete(session)),
        ("dock hide", &|| {
            e.panel.borrow_mut().escape();
        }),
    ];
    e.panel.borrow_mut().reduce_motion = Some(false);
    for (name, f) in &cases {
        let (n, secs, layers) = slide(*f);
        println!("motion: {name}: {n} animations, {:.0} ms: {layers:?}", secs * 1000.0);
        assert!(n > 0, "{name}: slides");
        assert!((0.12..=0.40).contains(&secs), "{name}: smooth 0.2 s, took {secs:.3} s");
        if name.starts_with("rail") {
            // The rail and the resized column move as two coherent surfaces. Alpha
            // is reserved for the rail, and the transcript never cross-fades.
            assert_eq!(layers.iter().filter(|l| l.contains("kit.document.x")).count(), 2, "{name}: {layers:?}");
            assert_eq!(layers.iter().filter(|l| l.contains("kit.document.alpha")).count(), 1, "{name}: {layers:?}");
            assert!(layers.iter().all(|l| !l.contains("opacity")), "{name}: unexpected cross-fade: {layers:?}");
            assert!(layers.len() <= 4, "{name}: the individual controls should stay still: {layers:?}");
        }
        e.pump(0.05);
    }
    e.panel.borrow_mut().reduce_motion = Some(true);
    for (name, f) in &cases {
        let (n, ..) = slide(*f);
        assert_eq!(n, 0, "{name}: Reduce Motion = no slide/fade");
        e.pump(0.05);
    }
    assert!(e.m().dock.is_none() && !e.m().rail.open);
}

/// Dark fixture, one pixel per point. Find the divider against the empty lower
/// portion of the rail and check the whole strip behind it, not just its edge.
/// The panel must occlude the answer and composer even during the list fade.
fn assert_rail_frames(name: &str, images: &[RgbaImage]) {
    let mut previous = None;
    for (i, img) in images.iter().enumerate() {
        let w = img.width as usize;
        let h = img.height as usize;
        let pixel = |x: usize, y: usize| &img.data[(y * w + x) * 4..][..3];
        let pane = (0..=240).filter(|&x| pixel(x, h - 150)[0] > 13)
            .max_by_key(|&x| pixel(x, h - 150)[0]).map_or(0, |x| x + 1);
        let header = (4..40).any(|y| (30..160).any(|x| pixel(x, y)[0] > 80));
        assert!(header, "header missing on {w} {name} frame {i}");
        let bleed = (280..h - 30).any(|y| (0..pane.saturating_sub(3)).any(|x| pixel(x, y).iter().any(|&v| v > 15)));
        assert!(!bleed, "text or composer bled through the rail on {w} {name} frame {i}");
        if let Some(prev) = previous {
            let smooth = if name == "open" { pane + 1 >= prev } else { pane <= prev + 1 };
            assert!(smooth, "wrong direction at {w} {name} frame {i}: {prev} → {pane}");
        }
        previous = Some(pane);
        if w == 998 {
            let start = (pane + 3).max(100);
            let card = (start..w).find(|&x| pixel(x, h - 60)[0] >= 22).expect("composer border");
            let avatar = (start..w).find(|&x| {
                let c = pixel(x, 128);
                c[2] > 27 && c[1] < 28
            }).expect("assistant icon");
            assert!(card >= pane + 20, "history collided with the composer at {name} frame {i}");
            assert!(card.abs_diff(avatar) <= 2, "independent drift at {name} frame {i}: {card} vs {avatar}");
        }
    }
}

/// Exercise the actual AppKit search field, history scroll document, a multiline answer and
/// the same composer through opening, closing and a mid-flight reversal. Optional stills
/// capture the live presentation tree, including the native views between layer planes.
fn rail_live_transition() {
    use sage_design::prelude::{AccentPreset, ThemePalette, palette, set_palette};
    let theme = palette();
    set_palette(ThemePalette::dark(AccentPreset::PURPLE));
    let e = Env::new(echo(concat!(
        "По итогам встречи согласовали **семь изменений** в проекте.\n\n",
        "- **Поиск** по словам и по дате, с фильтром по текущей папке.\n",
        "- **Список заметок** с переходами к исходным документам.\n",
        "- **Календарь** с итогами встреч и следующими шагами.\n",
        "- **История** с закреплёнными чатами и разделами по дням.\n",
        "- **Проекты** с вложенными папками и общими метками.\n",
        "- **Заметки** с быстрым переходом к нужному абзацу.\n",
        "- **Интерфейс** со светлой и тёмной темой.\n\n",
        "## Дальше\n\nПроверить длинную переписку и сохранять позицию при открытии истории. ",
        "В узком окне важно, чтобы собеседник видел последние строки ответа."
    )));
    e.panel.borrow_mut().reduce_motion = Some(false);
    for q in ["Итоги работы над проектом", "Записи с прошлой недели", "Что решили на встрече?"] {
        e.panel.borrow_mut().new_chat();
        e.send(q);
    }
    if e.m().rail.open {
        e.panel.borrow_mut().toggle_rail();
    }
    e.key(KeyCode::Escape, Modifiers::NONE);
    let out = std::env::var_os("SAGE_RAIL_FRAMES").map(PathBuf::from);
    if let Some(dir) = &out {
        std::fs::create_dir_all(dir).unwrap();
    }
    let session = e.m().session;
    for (width, height) in [(998.0, 818.0), (674.0, 620.0)] {
        e.w.live_resize([Size { width, height }], |_| {});
        e.pump(0.45);
        assert_eq!(e.m().rail.overlay, width < 900.0);
        let composer = e.frame("composer").expect("closed composer");
        let mut frames = Vec::new();
        let mut capture = |name: &str, samples: usize| {
            if out.is_some() {
                e.w.window().display();
                kit_ui::testing::display_layers(&e.host.ns_view());
                let offsets: Vec<_> = (0..samples).map(|i| i as f64 / 120.0).collect();
                let imgs = kit_ui::testing::capture_presentation_series(&e.host, 1.0, &offsets).expect("live frames");
                assert_rail_frames(name, &imgs);
                for (i, img) in imgs.into_iter().enumerate() {
                    frames.push((format!("{width:.0}-{name}-{i:03}"), offsets[i] * 1000.0, img));
                }
            }
        };
        capture("closed", 1);
        for action in ["open", "close"] {
            record_render_stats(true);
            let _ = take_render_stats();
            let start = media_time();
            e.panel.borrow_mut().toggle_rail();
            e.host.render_now();
            let first = media_time() - start;
            capture(action, 37);
            e.pump(0.42);
            let stats = take_render_stats();
            record_render_stats(false);
            let worst = stats.iter().map(|s| ms(s.total)).fold(0.0, f64::max);
            println!("history {width:.0} {action}: first {:.2} ms, worst {worst:.2} ms, {} renders", first * 1000.0, stats.len());
            assert_eq!(e.m().rail.open, action == "open");
            assert_eq!(e.m().session, session);
            let after = e.frame("composer").unwrap();
            assert_eq!(composer.size, after.size, "composer reflow at {width} {action}");
            let distance = if width >= 900.0 && action == "open" { 120.0 } else { 0.0 };
            assert!((after.origin.x - composer.origin.x - distance).abs() <= 0.5);
            assert!(e.has_text("Дальше"));
            if action == "open" {
                assert!(e.frame("rail").is_some());
                assert!(e.has_text("Записи с прошлой недели"));
            }
        }
        // Reverse during the fastest part of the slide. Sample the live
        // position immediately before reversal and the new CA trajectory.
        if out.is_some() {
            e.panel.borrow_mut().toggle_rail();
            e.host.render_now();
            e.pump(0.068);
            capture("turn", 1);
            e.panel.borrow_mut().toggle_rail();
            e.host.render_now();
            capture("reverse", 37);
            e.pump(0.42);
        }
        // Encode PNGs only after the transitions, outside their frame budget.
        if let Some(dir) = &out {
            for (name, at, img) in frames {
                println!("history frame {name} {at:.1}");
                img.write_png(&dir.join(format!("{name}.png"))).unwrap();
            }
        }
        for wait in [0.062, 0.04, 0.078, 0.045, 0.4] {
            e.panel.borrow_mut().toggle_rail();
            e.pump(wait);
        }
        assert!(e.m().rail.open && e.frame("rail").is_some());
        assert_eq!(e.m().session, session);
        e.panel.borrow_mut().toggle_rail();
        e.pump(0.38);
        assert!(!e.m().rail.open && !e.has_text("Записи с прошлой недели"));
    }
    set_palette(theme);
}

/// The panel keeps its native editor and the reader's place in a long chat.
/// A click behind the narrow drawer only dismisses it, as does choosing the current chat.
fn rail_keeps_reader_and_draft() {
    let e = Env::new(echo("Записал."));
    e.send("Большой чат");
    if e.m().rail.open {
        e.panel.borrow_mut().toggle_rail();
    }
    let id = e.m().session;
    let messages = e.m().messages.clone();
    messages.borrow_mut().replace_all((0..180).map(|i| {
        sage_ai::Message::user(format!("Пункт плана №{i}"), Vec::new())
    }).collect());
    e.pump(0.45);
    e.focus_composer();
    e.typ("Черновик");
    e.key(KeyCode::LeftArrow, Modifiers::NONE);
    let center = Env::center(e.frame(("transcript", id.to_string())).unwrap());
    for _ in 0..8 {
        e.w.driver().scroll(center, 0.0, -120.0);
        e.pump(0.012);
    }
    e.pump(0.14);
    assert!(!messages.borrow().is_following(), "actually scrolled up");
    let geometry = || messages.borrow().scroll_geometry().unwrap();
    let top = geometry().offset.y;
    assert!(top > 0.0);
    for delay in [0.35, 0.072, 0.058, 0.37] {
        e.click_id("rail-toggle");
        e.pump(delay);
        assert_eq!(e.m().session, id);
        assert_eq!(e.text(), "Черновик");
        assert!(!messages.borrow().is_following(), "rail must not scroll to the bottom");
        assert!((geometry().offset.y - top).abs() <= 1.0, "scroll drift: {top} → {:?}", geometry());
    }
    e.typ("!");
    assert_eq!(e.text(), "Чернови!к", "insertion point survived the toggles");
    e.click_id("rail-toggle");
    e.pump(0.35);
    e.w.live_resize([Size { width: 674.0, height: 620.0 }], |_| {});
    e.pump(0.12);
    assert!(e.m().rail.open && e.m().rail.overlay);
    e.w.click(Point { x: 540.0, y: 180.0 });
    e.pump(0.34);
    assert!(!e.m().rail.open, "click behind overlay closes it");
    e.click_id("rail-toggle");
    e.pump(0.32);
    e.click_id(("rail-row", id.to_string()));
    assert!(!e.m().rail.open, "tapping the active chat returns to reading");
    e.pump(0.32);
    e.click_id("rail-toggle");
    e.pump(0.32);
    e.key(KeyCode::Escape, Modifiers::NONE);
    assert!(!e.m().rail.open);
    assert_eq!(e.text(), "Чернови!к");
    assert_eq!(e.m().session, id);
}

/// Concept B side-by-side material (specs/06 §13.3): presentation captures of the panel at the chat
/// column of the 1180×760 window (934×760) and of the 920×620 one (674×620, rail overlay), dark +
/// light, ru, @2x → `$CHAT_PANEL_OUT` (default `<tmp>/sage-chat-panel`) as `concept-b-<state>-<scheme>.png`,
/// the mockup states `agent` (change card + confirm dock), `compose` (scope chip + @-popover),
/// `engine` (cloud error card + model menu) and `min-rail`.
fn concept_b_shots() {
    let dir = std::env::var_os("CHAT_PANEL_OUT").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("sage-chat-panel"));
    std::fs::create_dir_all(&dir).unwrap();
    let shoot = |e: &Env, state: &str| {
        for (scheme, name) in [(ColorScheme::Dark, "dark"), (ColorScheme::Light, "light")] {
            sage_design::prelude::set_palette(if name == "dark" {
                sage_design::prelude::ThemePalette::dark(sage_design::prelude::AccentPreset::GREEN)
            } else {
                sage_design::prelude::ThemePalette::light(sage_design::prelude::AccentPreset::GREEN)
            });
            e.host.set_color_scheme(Some(scheme));
            // As the app's theme switch does (`lifecycle.rs`: `window.set_appearance`): native
            // controls (field editors, menus) follow the window's appearance, not the kit scheme.
            set_window_appearance(e, scheme);
            kit_ui::invalidate();
            e.pump(0.4);
            // A parked window gets no AppKit display cycle: draw native controls (text fields,
            // menu buttons) for the new appearance before compositing.
            e.w.window().display();
            kit_ui::testing::display_layers(&e.host.ns_view());
            let img = kit_ui::testing::capture_presentation(&e.host, 2.0).expect("capture");
            img.write_png(&dir.join(format!("concept-b-{state}-{name}.png"))).unwrap();
        }
        sage_design::prelude::set_palette(sage_design::prelude::ThemePalette::dark(sage_design::prelude::AccentPreset::GREEN));
        e.host.set_color_scheme(Some(ColorScheme::Dark));
        set_window_appearance(e, ColorScheme::Dark);
        kit_ui::invalidate();
        e.pump(0.05);
    };
    WITH_KEY.store(true, std::sync::atomic::Ordering::SeqCst);
    let e = Env::new(script("edit-note.json"));
    WITH_KEY.store(false, std::sync::atomic::Ordering::SeqCst);
    e.engines.select(AiEngine::DeepSeek);
    e.w.live_resize([Size { width: 934.0, height: 760.0 }], |_| {});
    if !e.m().rail.open {
        e.panel.borrow_mut().toggle_rail();
    }
    e.send("Добавь итог в План и удали черновики из Meetings/Черновики");
    e.providers.set_current(script("delete-confirm.json"));
    e.focus_composer();
    e.typ("Удали Inbox");
    e.key(KeyCode::Return, Modifiers::NONE);
    e.until("dock", |e| matches!(e.m().dock, Some(Dock::Confirm { .. })));
    shoot(&e, "agent");
    e.key(KeyCode::Escape, Modifiers::NONE);
    e.wait_idle();

    e.focus_composer();
    e.typ("Сравни с @бюд");
    e.until("mention popover", |e| matches!(e.m().popover, Some(Popover::Mention { .. })) && e.has_text("Бюджеты"));
    shoot(&e, "compose");
    e.key(KeyCode::Escape, Modifiers::NONE);
    e.panel.borrow_mut().composer.clear();

    e.panel.borrow_mut().toggle_rail();
    e.providers.set_current(script("cloud-timeout.json"));
    e.send("А что по ретро?");
    e.click_id("model-chip");
    e.until("model menu", |e| e.m().model_menu_open.get());
    shoot(&e, "engine");
    e.key(KeyCode::Escape, Modifiers::NONE);

    e.w.live_resize([Size { width: 674.0, height: 620.0 }], |_| {});
    e.panel.borrow_mut().toggle_rail();
    e.pump(0.3);
    assert!(e.m().rail.overlay, "rail overlays at the minimum window");
    shoot(&e, "min-rail");
    e.engines.select(AiEngine::Local);
    Secrets(&SECRETS).delete(DEEPSEEK_KEY_ACCOUNT);
    println!("shots: {}", dir.display());
}

/// No truncation of header/composer/rail texts at the minimum window, en and ru.
fn no_truncation_min_window() {
    for lang in [AppLanguage::Ru, AppLanguage::En] {
        set_language(lang);
        let e = Env::new(echo("ok"));
        // The chat column at the 920×620 window (sidebar 246 pt).
        e.w.live_resize([Size { width: 920.0 - 246.0, height: 620.0 }], |_| {});
        e.focus_composer();
        e.typ("текст");
        e.panel.borrow_mut().toggle_rail();
        e.pump(0.32);
        assert!(e.m().rail.overlay, "rail overlays at the minimum window");
        let field = Env::center(e.frame("composer-field").unwrap());
        assert!(!e.w.driver().focus_text_field_at(field), "the shade must intercept clicks");
        assert_eq!(e.text(), "текст");
        // Panel-owned areas only (the transcript's empty state is W11's): header, rail, composer.
        let areas = ["chat-header", "composer", "rail"].map(|id| e.frame(id).expect(id));
        let inside = |r: &Rect| areas.iter().any(|a| r.origin.x >= a.origin.x && r.origin.y >= a.origin.y && r.origin.x < a.origin.x + a.size.width && r.origin.y < a.origin.y + a.size.height);
        let cut: Vec<(String, Rect)> = e.host.truncated_texts().into_iter().filter(|(_, r)| inside(r)).collect();
        assert!(cut.is_empty(), "{lang:?}: truncated {cut:?}");
        e.panel.borrow_mut().toggle_rail();
        e.pump(0.32);
        e.focus_composer();
        e.typ("!");
        assert_eq!(e.text(), "текст!");
    }
    set_language(AppLanguage::Ru);
}

// ---------------------------------------------------------------- runner

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

unsafe extern "C" {
    fn CACurrentMediaTime() -> f64;
}

/// `NSWindow.appearance` of the test window (what `kit_ui::window::Window::set_appearance` sets).
fn set_window_appearance(e: &Env, scheme: ColorScheme) {
    use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua};
    // SAFETY: AppKit appearance-name constants.
    let name = unsafe { if scheme == ColorScheme::Dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } };
    e.w.window().setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}

/// Core Animation's clock (the time base of `beginTime`).
fn media_time() -> f64 {
    // SAFETY: plain C clock read.
    unsafe { CACurrentMediaTime() }
}

/// End times (`beginTime + duration`, CA media time) of the animations attached under `view`,
/// skipping what `kit_ui::testing::animated_layers` skips (repeat-forever, AppKit scrollers).
fn animation_ends(view: &objc2_app_kit::NSView) -> Vec<f64> {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    let mut out = Vec::new();
    for l in kit_ui::testing::layer_tree(view) {
        if l.delegate().is_some_and(|d| {
            // SAFETY: a layer delegate is an Objective-C object.
            let d: &AnyObject = unsafe { &*(objc2::rc::Retained::as_ptr(&d) as *const AnyObject) };
            d.class().name().to_string_lossy().contains("Scroller")
        }) {
            continue;
        }
        let Some(keys) = l.animationKeys() else { continue };
        for k in keys.iter() {
            // SAFETY: plain getters on a `CAAnimation` the layer just reported (CAMediaTiming).
            let a: Option<objc2::rc::Retained<AnyObject>> = unsafe { msg_send![&*l, animationForKey: &*k] };
            let Some(a) = a else { continue };
            let (begin, duration, repeat, repeat_for): (f64, f64, f32, f64) =
                unsafe { (msg_send![&*a, beginTime], msg_send![&*a, duration], msg_send![&*a, repeatCount], msg_send![&*a, repeatDuration]) };
            if repeat.is_infinite() || repeat_for.is_infinite() {
                continue;
            }
            out.push(begin + duration * f64::from(repeat.max(1.0)));
        }
    }
    out
}

/// Debug builds are ~5–10× slower than release; budgets are asserted on release runs.
fn slack() -> f64 {
    if cfg!(debug_assertions) { 10.0 } else { 1.0 }
}

fn main() {
    LazyLock::force(&SUITE);
    sage_design::prelude::SageFonts::register().ok();
    set_language(AppLanguage::Ru);
    let filter = std::env::args().nth(1);
    let tests: Vec<(&str, fn())> = vec![
        ("send_and_newlines", send_and_newlines),
        ("stop_with_esc_and_button", stop_with_esc_and_button),
        ("edit_last_with_up", edit_last_with_up),
        ("vault_links", vault_links),
        ("scope_chip", scope_chip),
        ("mention_flow", mention_flow),
        ("slash_commands", slash_commands),
        ("drop_rows", drop_rows),
        ("quote_from_editor", quote_from_editor),
        ("confirm_dock", confirm_dock),
        ("engine_switch", engine_switch),
        ("think_longer_chip", think_longer_chip),
        ("context_ring", context_ring),
        ("rail", rail),
        ("rail_500", rail_500),
        ("per_vault_and_context", per_vault_and_context),
        ("setup_card", setup_card),
        ("regenerate_asks_about_changes", regenerate_asks_about_changes),
        ("voice_in_composer", voice_in_composer),
        ("answer_locally_after_cloud_error", answer_locally_after_cloud_error),
        ("no_truncation_min_window", no_truncation_min_window),
        ("concept_b_shots", concept_b_shots),
        ("rail_and_dock_motion", rail_and_dock_motion),
        ("rail_live_transition", rail_live_transition),
        ("rail_keeps_reader_and_draft", rail_keeps_reader_and_draft),
    ];
    let mut failed = Vec::new();
    for (name, f) in tests {
        if filter.as_deref().is_some_and(|x| !name.contains(x)) {
            continue;
        }
        let r = std::panic::catch_unwind(f);
        match r {
            Ok(()) => println!("ok   {name}"),
            Err(e) => {
                let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                println!("FAIL {name}: {msg}");
                failed.push(name);
            }
        }
    }
    clear_suite(SUITE.name(), kit_platform::prefs::standard());
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join(format!("sage-chat-panel-secrets-{}", std::process::id())));
    if !failed.is_empty() {
        eprintln!("{} failed: {failed:?}", failed.len());
        std::process::exit(1);
    }
}

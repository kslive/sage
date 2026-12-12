//! Settings (W17) interaction tests: every row against its service, offscreen (`TestWindow`, never
//! shown, key or active). Defaults go to one scratch suite (`SAGE_DEFAULTS_SUITE`, deleted at the end),
//! git runs on a temp vault with a local bare remote, the updater talks to a fake GitHub feed on
//! 127.0.0.1, speech models are "installed" into a temp root, the login item is a fake (no real
//! `SMAppService` registration). Also: no truncated/overlapping text in ru + en at the minimum window
//! (920 × 620 → Settings area 674 × 576) and a typical one, and tab-switch render time.
//! Main thread, no libtest harness. Filter: `cargo test -p sage-app --test settings_interaction -- <name>`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use kit_ui::host::{record_render_stats, take_render_stats};
use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use kit_updater::{UpdaterConfig, UpdaterHost, UpdaterPhase, UpdaterService, UpdaterTimings};
use sage_app::model::SettingsTab;
use sage_app::ui::settings::worker::spawn_then;
use sage_app::ui::settings::{LoginItem, SettingsDeps, SettingsHost, settings_view, tab_titles};
use sage_core::git::{GitSyncFrequency, GitSyncOutcome};
use sage_core::localization::{self, AppLanguage, Key, tr};
use sage_core::settings::Settings;
use sage_design::prelude::*;
use sage_speech::{Selection, SpeechBackends, SpeechPrefs, SpeechService};
use sage_vault::Vault;
use kit_cloud::mock::{MockScript, MockServer};
use kit_platform::http::CancelToken;
use sage_ai::engine::{EngineConfig, EngineStore};
use sage_ai::models::{ModelsConfig, ModelsService};
use sage_app::ui::engine_switcher::{EngineUi, engine_settings_section};

const SUITE: &str = "dev.kslive.sage.tests.SettingsInteraction";
/// Settings area of the minimum window: 920 − 246 (sidebar) × 620 − 44 (titlebar).
const MIN: Size = Size { width: 674.0, height: 576.0 };
/// Settings area of the default 1180 × 760 window.
const TYP: Size = Size { width: 934.0, height: 716.0 };

// ───────────────────────────── fixtures ─────────────────────────────

/// Temp dir under `$TMPDIR/*.noindex`, removed on drop.
struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let d = std::env::temp_dir().join(format!("sage-settings-{name}-{}.noindex", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Sandbox(PathBuf::from(kit_updater::resolving_symlinks_in_path(&d.to_string_lossy())))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct FakeLogin {
    on: AtomicBool,
    sets: AtomicUsize,
}

impl LoginItem for FakeLogin {
    fn is_enabled(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }
    fn set_enabled(&self, on: bool) -> bool {
        self.sets.fetch_add(1, Ordering::SeqCst);
        self.on.store(on, Ordering::SeqCst);
        on
    }
}

/// The shell side, over a temp vault: real git through the same worker → main path the app uses.
#[derive(Default)]
struct TestHost {
    vault: RefCell<Option<Vault>>,
    /// Folder the fake `NSOpenPanel` «picks».
    pick: RefCell<Option<PathBuf>>,
    vault_changes: Cell<u32>,
    in_flight: Rc<Cell<bool>>,
    guard: Rc<Cell<(u32, u32)>>,
    toasts: Rc<RefCell<Vec<(String, bool)>>>,
    updater: RefCell<Option<UpdaterService>>,
    tour_opens: Cell<u32>,
}

impl SettingsHost for TestHost {
    fn change_vault(&self) {
        self.vault_changes.set(self.vault_changes.get() + 1);
        if let Some(p) = self.pick.borrow_mut().take() {
            Settings.set_vault(&p);
            kit_ui::invalidate();
        }
    }
    fn vault(&self) -> Option<Vault> {
        self.vault.borrow().clone()
    }
    fn git_sync(&self, done: Box<dyn FnOnce(&GitSyncOutcome)>) {
        let Some(vault) = self.vault() else { return };
        if self.in_flight.get() {
            return;
        }
        self.in_flight.set(true);
        let (flight, toasts) = (self.in_flight.clone(), self.toasts.clone());
        spawn_then(
            "test-git-sync",
            move || vault.git().sync("Sage: settings test sync"),
            move |o: GitSyncOutcome| {
                flight.set(false);
                let (_, text, err) = localization::git_sync_toast(&o, localization::language());
                toasts.borrow_mut().push((text, err));
                done(&o);
                kit_ui::invalidate();
            },
        );
    }
    fn git_sync_in_flight(&self) -> bool {
        self.in_flight.get()
    }
    fn git_guard_begin(&self) {
        let (b, e) = self.guard.get();
        self.guard.set((b + 1, e));
    }
    fn git_guard_end(&self) {
        let (b, e) = self.guard.get();
        self.guard.set((b, e + 1));
    }
    fn toast(&self, _icon: &str, text: &str, is_error: bool) {
        self.toasts.borrow_mut().push((text.to_owned(), is_error));
    }
    fn updater(&self) -> Option<UpdaterService> {
        self.updater.borrow().clone()
    }
    fn replay_whats_new(&self) {
        self.tour_opens.set(self.tour_opens.get() + 1);
    }
}

struct Rig {
    host: Rc<TestHost>,
    login: Arc<FakeLogin>,
    deps: SettingsDeps,
    tab: State<SettingsTab>,
}

fn rig(speech: Option<SpeechService>) -> Rig {
    let host = Rc::new(TestHost::default());
    let login = Arc::new(FakeLogin::default());
    login.on.store(true, Ordering::SeqCst);
    let deps = SettingsDeps { host: host.clone(), login_item: login.clone(), speech, ai_cards: None };
    Rig { host, login, deps, tab: State::new(SettingsTab::General) }
}

fn open(r: &Rig, tab: SettingsTab, size: Size) -> (Host, TestWindow) {
    r.tab.set(tab);
    let (d, t) = (r.deps.clone(), r.tab.clone());
    let host = Host::new(move || settings_view(&d, &t));
    let w = TestWindow::new(&host, size);
    w.pump(0.3);
    (host, w)
}

fn lang(l: AppLanguage) {
    Settings.set_language(l);
    kit_ui::invalidate();
}

fn ru(k: Key) -> &'static str {
    tr(AppLanguage::Ru, k)
}

/// Pumps until `f` holds (or panics with `what` after `secs`).
fn wait_until(w: &TestWindow, secs: f64, what: &str, f: impl Fn() -> bool) {
    let t0 = Instant::now();
    while !f() {
        assert!(t0.elapsed().as_secs_f64() < secs, "timed out waiting for {what}");
        w.pump(0.05);
    }
    w.pump(0.1);
}

fn centre(host: &Host, text: &str) -> Point {
    let r = host.frame_of_text(text).unwrap_or_else(|| panic!("no text «{text}»: {:?}", texts(host)));
    Point::new(r.mid_x(), r.mid_y())
}

fn texts(host: &Host) -> Vec<String> {
    host.texts().into_iter().map(|(s, _)| s).collect()
}

fn has(host: &Host, text: &str) -> bool {
    host.frame_of_text(text).is_some()
}

fn click(w: &TestWindow, p: Point) {
    assert!(w.host().hit_target_at(p).is_some(), "nothing interactive at {p:?}");
    w.driver().move_to(p);
    assert!(kit_ui::testing::cursor_is(Cursor::PointingHand), "no hand over setting at {p:?}");
    w.click(p);
    w.pump(0.25);
}

fn click_text(w: &TestWindow, text: &str) {
    let p = centre(w.host(), text);
    click(w, p);
}

/// The control at the right end of the row titled `title` (toggles are tap targets, not buttons):
/// scans the row's centre line from the right edge.
fn row_control(host: &Host, title: &str, width: f64) -> Point {
    let t = host.frame_of_text(title).unwrap_or_else(|| panic!("no row «{title}»"));
    for dy in [8.0, 0.0, 14.0, 4.0, 20.0] {
        let y = t.min_y() + dy;
        let mut x = width - 2.0;
        while x > t.max_x() {
            let p = Point::new(x, y);
            if host.hit_target_at(p).is_some() {
                return p;
            }
            x -= 2.0;
        }
    }
    panic!("no control on the row «{title}»");
}

/// The `label` button on the same row as `anchor` (several rows have «Выбрать»).
fn button_near(host: &Host, label: &str, anchor: &str) -> Point {
    let a = host.frame_of_text(anchor).unwrap_or_else(|| panic!("no «{anchor}»"));
    let r = host
        .frames_of_text(label)
        .into_iter()
        .filter(|r| r.mid_y() >= a.min_y() - 6.0 && r.mid_y() <= a.min_y() + 70.0)
        .min_by(|x, y| (x.mid_y() - a.mid_y()).abs().total_cmp(&(y.mid_y() - a.mid_y()).abs()))
        .unwrap_or_else(|| panic!("no «{label}» next to «{anchor}»"));
    Point::new(r.mid_x(), r.mid_y())
}

/// No text is truncated, sticks out of the view, or overlaps another text. User data that may be
/// arbitrarily long (the git remote, commit subjects) is single-line and truncates by design: those
/// strings are listed in `user_data`.
fn assert_fits_except(host: &Host, size: Size, what: &str, user_data: &[&str]) {
    host.render_now();
    let cut: Vec<_> = host.truncated_texts().into_iter().filter(|(s, _)| !user_data.iter().any(|u| s.contains(u))).collect();
    assert!(cut.is_empty(), "{what}: truncated {cut:?}");
    let all = host.texts();
    for (s, r) in &all {
        assert!(r.min_x() >= -0.5 && r.max_x() <= size.width + 0.5, "{what}: «{s}» outside the view {r:?}");
    }
    for (i, (a, ra)) in all.iter().enumerate() {
        for (b, rb) in all.iter().skip(i + 1) {
            let w = ra.max_x().min(rb.max_x()) - ra.min_x().max(rb.min_x());
            let h = ra.max_y().min(rb.max_y()) - ra.min_y().max(rb.min_y());
            assert!(!(w > 1.0 && h > 1.0), "{what}: «{a}» {ra:?} overlaps «{b}» {rb:?}");
        }
    }
}

fn assert_fits(host: &Host, size: Size, what: &str) {
    assert_fits_except(host, size, what, &[]);
}

/// Fit check of the current tab in ru and en at the minimum and the typical size, plus the minimum
/// width at a height that realizes every lazily placed card.
fn fits_everywhere(r: &Rig, tab: SettingsTab, what: &str) {
    for l in [AppLanguage::Ru, AppLanguage::En] {
        lang(l);
        for size in [MIN, TYP, Size { width: MIN.width, height: 2400.0 }] {
            let (host, _w) = open(r, tab, size);
            assert_fits(&host, size, &format!("{what} {l:?} {}×{}", size.width, size.height));
        }
    }
    lang(AppLanguage::Ru);
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("/usr/bin/git").args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

// ───────────────────────────── tests ─────────────────────────────

/// Main-thread render time of the switches to one tab (ms; the slowest render of each switch).
struct SwitchTimes {
    tab: SettingsTab,
    /// First visit in this process (kit-ui text layouts, CoreText and layer caches empty).
    cold: f64,
    cold_parts: String,
    /// Later visits, each after the tab's text layouts aged out of kit-ui's cache (a revisit after
    /// using the app, not an immediate flip back), sorted.
    revisits: Vec<f64>,
    worst_parts: String,
}

impl SwitchTimes {
    fn p90(&self) -> f64 {
        self.revisits[(self.revisits.len() * 9).div_ceil(10) - 1]
    }
    fn row(&self) -> String {
        let v = &self.revisits;
        format!(
            "| {:?} | {:.2} | {:.2} | {:.2} | {:.2} | {} | {} |",
            self.tab,
            self.cold,
            v[v.len() / 2],
            self.p90(),
            v[v.len() - 1],
            self.cold_parts,
            self.worst_parts
        )
    }
}

const SWITCH_TABLE_HEAD: &str =
    "| tab | cold ms | revisit median | revisit p90 | revisit worst | cold layout/reconcile/commit | worst revisit layout/reconcile/commit |";

/// Clicks through `tabs` (`(tab, marker shown on it)`) `1 + revisits` times and times every switch.
/// Between rounds an unrelated host runs 9 layout passes, so kit-ui's text-layout cache (entries
/// unused for 8 passes are dropped) no longer holds the tab's texts; process-wide CoreText caches stay
/// warm, as in the app.
fn time_switches(r: &Rig, host: &Host, w: &TestWindow, tabs: &[(SettingsTab, &str)], revisits: usize) -> Vec<SwitchTimes> {
    let tick = State::new(0u64);
    let t = tick.clone();
    let aux = Host::new(move || Text::new(format!("aux {}", t.get())).into_view());
    let _aux_w = TestWindow::new(&aux, Size::new(120.0, 40.0));
    let mut out: Vec<SwitchTimes> = tabs
        .iter()
        .map(|(t, _)| SwitchTimes { tab: *t, cold: 0.0, cold_parts: String::new(), revisits: Vec::new(), worst_parts: String::new() })
        .collect();
    for round in 0..=revisits {
        for (i, (tab, marker)) in tabs.iter().enumerate() {
            if round > 0 {
                for _ in 0..9 {
                    tick.set(tick.get() + 1);
                    aux.render_now();
                }
            }
            let title = tab_titles(AppLanguage::Ru).into_iter().find(|(t, _)| t == tab).unwrap().1;
            record_render_stats(true);
            click_text(w, title);
            let stats = take_render_stats();
            record_render_stats(false);
            assert_eq!(r.tab.get(), *tab, "click on «{title}» did not switch");
            assert!(has(host, marker), "{tab:?}: «{marker}» not shown");
            let slowest = stats.iter().max_by_key(|s| s.total).expect("the switch rendered");
            let ms = slowest.total.as_secs_f64() * 1e3;
            let f = |d: Duration| d.as_secs_f64() * 1e3;
            let parts = format!("{:.1}/{:.1}/{:.1}", f(slowest.layout), f(slowest.reconcile), f(slowest.commit));
            if round == 0 {
                out[i].cold = ms;
                // Deferred content (e.g. Git's native fields) renders after the first frame.
                out[i].cold_parts = match stats.len() {
                    1 => parts,
                    n => format!("{parts}, first frame {:.2} of {n}", f(stats[0].total)),
                };
            } else {
                if out[i].revisits.iter().all(|&x| x < ms) {
                    out[i].worst_parts = parts;
                }
                out[i].revisits.push(ms);
            }
        }
    }
    for t in &mut out {
        t.revisits.sort_by(f64::total_cmp);
    }
    out
}

/// < 8 ms main thread (release; debug reports only): the first visit, and revisits at p90 (one
/// scheduler hiccup on a loaded machine must not fail the run; the worst is printed).
fn assert_switch_budget(times: &[SwitchTimes]) {
    let mut report = sage_bench::Report::new("settings");
    let prefix = if times.len() == 1 { "settings_ai" } else { "settings_tab" };
    report.metric(&format!("{prefix}_cold_ms_max"), times.iter().map(|t| t.cold).fold(0.0, f64::max), "ms", Some(8.0));
    report.metric(&format!("{prefix}_warm_ms_p90_max"), times.iter().map(|t| t.p90()).fold(0.0, f64::max), "ms", Some(8.0));
    if cfg!(debug_assertions) {
        return;
    }
    for t in times {
        assert!(t.cold < 8.0, "{:?}: first visit {:.2} ms ≥ 8 ms ({})", t.tab, t.cold, t.cold_parts);
        assert!(t.p90() < 8.0, "{:?}: revisit p90 {:.2} ms ≥ 8 ms", t.tab, t.p90());
    }
}

/// Every tab label switches the page (each tab's marker row appears, the previous one is gone) and the
/// switch renders within the 8 ms main-thread budget. Prints the per-tab timing table.
fn tabs_switch_fast() {
    let sb = Sandbox::new("tabs");
    sage_speech::testing::install_giga(&sb.0).unwrap();
    let r = rig(Some(speech_service(&sb.0, None)));
    lang(AppLanguage::Ru);
    let (host, w) = open(&r, SettingsTab::General, MIN);
    let markers = [
        (SettingsTab::Speech, ru(Key::SettingsWhisperSection)),
        (SettingsTab::Appearance, ru(Key::SettingsAccent)),
        (SettingsTab::Git, ru(Key::SettingsGitConnectTitle)),
        (SettingsTab::Updates, ru(Key::SettingsAutoUpdate)),
        (SettingsTab::About, ru(Key::BrandTagline)),
        (SettingsTab::General, ru(Key::SettingsSpellcheck)),
    ];
    let times = time_switches(&r, &host, &w, &markers, 10);
    assert!(!has(&host, ru(Key::SettingsAccent)), "previous tab content still mounted");
    println!("  tab switch, main-thread render at 674×576 (General was open first, so its cold = a revisit):");
    println!("  {SWITCH_TABLE_HEAD}");
    for t in &times {
        println!("  {}", t.row());
    }
    assert_switch_budget(&times);
}

/// Основные: language switches live, «Изменить» goes through the shell and shows the new folder,
/// launch at login mirrors the login item, spell check writes `sage.gen.spell`.
fn general_rows() {
    let r = rig(None);
    let sb = Sandbox::new("general");
    let first = sb.0.join("notes");
    std::fs::create_dir_all(&first).unwrap();
    Settings.set_vault(&first);
    lang(AppLanguage::Ru);
    let (host, w) = open(&r, SettingsTab::General, MIN);

    // Language: «English» → strings switch without reopening.
    click_text(&w, "English");
    assert_eq!(Settings.language(), AppLanguage::En);
    assert!(has(&host, tr(AppLanguage::En, Key::SettingsLanguage)), "strings did not switch live");
    assert!(has(&host, "General"), "tab strip not in English");
    click_text(&w, "Русский");
    assert_eq!(Settings.language(), AppLanguage::Ru);
    assert!(has(&host, "Основные"));

    // Folder.
    let second = sb.0.join("other");
    std::fs::create_dir_all(&second).unwrap();
    *r.host.pick.borrow_mut() = Some(second.clone());
    click_text(&w, ru(Key::SettingsChange));
    assert_eq!(r.host.vault_changes.get(), 1);
    assert_eq!(Settings.vault_path().as_deref(), Some(second.as_path()));
    let shown = host.texts().into_iter().any(|(s, _)| s.ends_with("/other"));
    assert!(shown, "new folder not shown: {:?}", texts(&host));

    // Launch at login: off → the login item is unregistered and the wish persisted; on again.
    let p = row_control(&host, ru(Key::SettingsStartup), MIN.width);
    click(&w, p);
    wait_until(&w, 3.0, "login item off", || !r.login.on.load(Ordering::SeqCst));
    assert!(!Settings.launch_at_login());
    click(&w, p);
    wait_until(&w, 3.0, "login item on", || r.login.on.load(Ordering::SeqCst));
    assert!(Settings.launch_at_login());
    assert_eq!(r.login.sets.load(Ordering::SeqCst), 2);

    // Spell check.
    let before = Settings.spellcheck();
    click(&w, row_control(&host, ru(Key::SettingsSpellcheck), MIN.width));
    assert_eq!(Settings.spellcheck(), !before);
    click(&w, row_control(&host, ru(Key::SettingsSpellcheck), MIN.width));
    assert_eq!(Settings.spellcheck(), before);
    fits_everywhere(&r, SettingsTab::General, "general");
}

/// Оформление: theme cards and accent swatches write the theme keys.
fn appearance_rows() {
    let r = rig(None);
    lang(AppLanguage::Ru);
    let (host, w) = open(&r, SettingsTab::Appearance, MIN);
    click_text(&w, ru(Key::ThemeLight));
    assert_eq!(Settings.theme_mode(), AppTheme::Light);
    click_text(&w, ru(Key::ThemeDark));
    assert_eq!(Settings.theme_mode(), AppTheme::Dark);
    // Swatches: the row control scan finds the right-most one (coral), then step left to blue.
    let coral = row_control(&host, ru(Key::SettingsAccent), MIN.width);
    click(&w, coral);
    assert_eq!(Settings.theme_accent().id, "coral");
    let blue = Point::new(coral.x - 3.0 * 33.0, coral.y);
    click(&w, blue);
    assert_eq!(Settings.theme_accent().id, "blue");
    Settings.set_theme_accent(&AccentPreset::GREEN);
    fits_everywhere(&r, SettingsTab::Appearance, "appearance");
}

/// Git: connect a temp vault to a local bare remote through the form, sync (commit + push), toggle
/// auto-sync and the frequency, disconnect.
fn git_connect_sync_disconnect() {
    let sb = Sandbox::new("git");
    let bare = sb.0.join("remote.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "-q"]);
    let vault_dir = sb.0.join("vault");
    std::fs::create_dir_all(&vault_dir).unwrap();
    std::fs::write(vault_dir.join("Plan.md"), "# Plan\n").unwrap();
    let r = rig(None);
    *r.host.vault.borrow_mut() = Some(Vault::open(&vault_dir).unwrap());
    Settings.set_git_remote(None);
    lang(AppLanguage::Ru);
    let (host, w) = open(&r, SettingsTab::Git, MIN);
    assert!(has(&host, ru(Key::SettingsGitConnectTitle)), "connect form not shown");

    // Type the remote into the URL field and connect.
    let field = centre(&host, "https://github.com/user/notes.git");
    w.set_key_for_test(true);
    assert!(w.driver().focus_text_field_at(field), "URL field not focusable");
    assert!(w.type_text(&bare.to_string_lossy()), "typing into the URL field failed");
    w.pump(0.2);
    click_text(&w, ru(Key::SettingsGitConnect));
    wait_until(&w, 20.0, "connected card", || has(&host, ru(Key::SettingsSyncNow)));
    assert_eq!(Settings.git_remote().as_deref(), Some(bare.to_string_lossy().as_ref()));
    assert_eq!(r.host.guard.get(), (1, 1), "connect must run inside the save guard");
    assert!(r.host.toasts.borrow().iter().all(|(_, err)| !err), "connect toasted an error: {:?}", r.host.toasts.borrow());

    // Sync now: commits the note and pushes it to the bare remote; «Последние коммиты» appear.
    std::fs::write(vault_dir.join("Ideas.md"), "# Ideas\n").unwrap();
    click_text(&w, ru(Key::SettingsSyncNow));
    wait_until(&w, 20.0, "recent commits", || has(&host, ru(Key::SettingsRecentCommits)));
    let pushed: u32 = git(&bare, &["rev-list", "--all", "--count"]).parse().unwrap();
    assert!(pushed >= 1, "nothing pushed to the bare remote");
    assert!(has(&host, ru(Key::SettingsSynced)));

    // Auto-sync toggle and frequency.
    let autosync = Settings.git_autosync();
    click(&w, row_control(&host, ru(Key::SettingsAutoSync), MIN.width));
    assert_eq!(Settings.git_autosync(), !autosync);
    click_text(&w, ru(Key::SettingsFreqManual));
    assert_eq!(Settings.git_freq(), GitSyncFrequency::Manual);
    click_text(&w, ru(Key::SettingsFreqOnChange));
    assert_eq!(Settings.git_freq(), GitSyncFrequency::OnChange);
    Settings.set_git_autosync(true);

    for l in [AppLanguage::Ru, AppLanguage::En] {
        lang(l);
        w.pump(0.2);
        assert_fits_except(&host, MIN, &format!("git connected {l:?}"), &["remote", "Sage: settings test sync"]);
    }
    lang(AppLanguage::Ru);
    w.pump(0.2);

    // Disconnect → the form again, `origin` removed, cached remote cleared.
    click_text(&w, ru(Key::SettingsDisconnect));
    wait_until(&w, 10.0, "connect form after disconnect", || has(&host, ru(Key::SettingsGitConnectTitle)));
    assert_eq!(Settings.git_remote(), None);
    assert!(git(&vault_dir, &["remote"]).is_empty(), "origin still configured");
    drop(w);
    drop(host);
    fits_everywhere(&r, SettingsTab::Git, "git connect form");
}

// ── updater fixtures (fake GitHub feed, in-memory host) ──

const FEED_PATH: &str = "/repos/kslive/sage/releases?per_page=20";

type Routes = Arc<Mutex<HashMap<String, (u16, Vec<u8>)>>>;

fn feed_server() -> (String, Routes) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes: Routes = Arc::default();
    let rt = routes.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let rt = rt.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    return;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                let (status, body) = rt.lock().unwrap().get(&path).cloned().unwrap_or((404, b"{}".to_vec()));
                let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    (base, routes)
}

#[derive(Default)]
struct UpHost {
    bundle: String,
    bools: Mutex<HashMap<String, bool>>,
    strings: Mutex<HashMap<String, String>>,
    dates: Mutex<HashMap<String, SystemTime>>,
    terminated: AtomicBool,
}

impl UpdaterHost for UpHost {
    fn bool(&self, key: &str) -> Option<bool> {
        self.bools.lock().unwrap().get(key).copied()
    }
    fn set_bool(&self, key: &str, v: bool) {
        self.bools.lock().unwrap().insert(key.into(), v);
    }
    fn string(&self, key: &str) -> Option<String> {
        self.strings.lock().unwrap().get(key).cloned()
    }
    fn set_string(&self, key: &str, v: &str) {
        self.strings.lock().unwrap().insert(key.into(), v.into());
    }
    fn date(&self, key: &str) -> Option<SystemTime> {
        self.dates.lock().unwrap().get(key).copied()
    }
    fn set_date(&self, key: &str, v: SystemTime) {
        self.dates.lock().unwrap().insert(key.into(), v);
    }
    fn remove(&self, key: &str) {
        self.bools.lock().unwrap().remove(key);
        self.strings.lock().unwrap().remove(key);
        self.dates.lock().unwrap().remove(key);
    }
    fn resolved_bundle_path(&self) -> String {
        self.bundle.clone()
    }
    fn current_version(&self) -> String {
        "2.0.0".into()
    }
    fn notify(&self, _title: &str, _body: &str) {}
    fn localized(&self, key: &str) -> String {
        sage_app::updater::localize(key)
    }
    fn terminate(&self) {
        self.terminated.store(true, Ordering::SeqCst);
    }
    fn apply_on_quit(&self, _staged_app: &str, _dest: &str, _relaunch: bool) {}
}

fn make_app(dir: &Path, version: &str) -> PathBuf {
    let app = dir.join("Sage.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(
        app.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string><key>CFBundleIdentifier</key><string>com.sage.app</string></dict></plist>"
        ),
    )
    .unwrap();
    app
}

/// Обновления against the fake feed: up to date → «Актуально»; a new version (auto-update off) →
/// «Доступна версия 2.0.1» + «Обновить» → download + verify → «Перезапустить» → restart; a feed error →
/// «Повторить»; the auto-update toggle persists through the updater.
fn updates_states() {
    let sb = Sandbox::new("updates");
    let (base, routes) = feed_server();
    let bundle = make_app(&sb.0.join("Applications"), "2.0.0");
    let host = Arc::new(UpHost { bundle: bundle.to_string_lossy().into_owned(), ..Default::default() });
    let mut config: UpdaterConfig = sage_app::updater::config(
        &sage_app::flavor::PROD_IDENTITY,
        &sage_app::flavor::PROD_FLAVOR,
        Some(format!("{base}{FEED_PATH}")),
    )
    .unwrap();
    config.staging_dir = sb.0.join("AS/PendingUpdate");
    config.temp_prefix = format!("sage-settings-test-{}", std::process::id());
    host.set_bool(&config.keys.auto_update, false);
    let timings = UpdaterTimings { cold_launch_delay: Duration::from_secs(3600), ..sage_app::updater::timings() };
    let svc = UpdaterService::new(host.clone(), config.clone(), timings, Arc::new(|_| kit_platform::main_thread::run_on_main(kit_ui::invalidate)));
    let r = rig(None);
    *r.host.updater.borrow_mut() = Some(svc.clone());
    lang(AppLanguage::Ru);

    // Up to date.
    let current = r#"[{"tag_name":"v2.0.0","body":"SHA256: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","prerelease":false,"published_at":null,"assets":[{"name":"Sage-2.0.0.zip","browser_download_url":"http://x/old.zip","size":1}]}]"#;
    routes.lock().unwrap().insert(FEED_PATH.into(), (200, current.as_bytes().to_vec()));
    let (host_v, w) = open(&r, SettingsTab::Updates, MIN);
    click_text(&w, &format!("{} 2.0", ru(Key::AppWhatsNewTitle)));
    assert_eq!(r.host.tour_opens.get(), 1);
    click_text(&w, ru(Key::SettingsCheckNow));
    wait_until(&w, 10.0, "up to date", || matches!(svc.phase(), UpdaterPhase::UpToDate(_)));
    assert!(has(&host_v, ru(Key::SettingsUpToDate)), "«Актуально» not shown");
    assert_fits(&host_v, MIN, "updates up-to-date");

    // A new version.
    let src = sb.0.join("src");
    let app = make_app(&src, "2.0.1");
    let zip = sb.0.join("Sage-2.0.1.zip");
    let st = Command::new("/usr/bin/ditto").args(["-c", "-k", "--sequesterRsrc", "--keepParent"]).arg(&app).arg(&zip).status().unwrap();
    assert!(st.success());
    let bytes = std::fs::read(&zip).unwrap();
    let zip_len = bytes.len() as i64;
    let sha = kit_updater::engine::sha256_hex_of_file(&zip).unwrap();
    let feed = format!(
        r#"[{{"tag_name":"v2.0.1","body":"Notes\n---\nSHA256: {sha}","prerelease":false,"published_at":"2026-12-01T10:00:00Z",
             "assets":[{{"name":"Sage-2.0.1.zip","browser_download_url":"{base}/dl/Sage-2.0.1.zip","size":{n}}},
                       {{"name":"Sage-2.0.1.zip.sha256","browser_download_url":"{base}/dl/Sage-2.0.1.zip.sha256","size":65}}]}}]"#,
        n = bytes.len()
    );
    {
        let mut rt = routes.lock().unwrap();
        rt.insert(FEED_PATH.into(), (200, feed.into_bytes()));
        rt.insert("/dl/Sage-2.0.1.zip".into(), (200, bytes));
        rt.insert("/dl/Sage-2.0.1.zip.sha256".into(), (200, format!("{sha}\n").into_bytes()));
    }
    click_text(&w, ru(Key::SettingsCheckNow));
    wait_until(&w, 10.0, "available", || matches!(svc.phase(), UpdaterPhase::Available(_)));
    let title = format!("{} 2.0.1", ru(Key::SettingsUpdateAvailable));
    assert!(has(&host_v, &title), "«{title}» not shown: {:?}", texts(&host_v));
    for l in [AppLanguage::Ru, AppLanguage::En] {
        lang(l);
        w.pump(0.2);
        assert_fits(&host_v, MIN, &format!("updates available {l:?}"));
        // «<size> · у вас 2.0.0»: the release size in the app language.
        let size = format!("{} · ", sage_core::formatting::file_size(zip_len, l));
        assert!(texts(&host_v).iter().any(|s| s.starts_with(&size)), "{l:?}: no «{size}…»: {:?}", texts(&host_v));
    }
    lang(AppLanguage::Ru);
    w.pump(0.2);
    click_text(&w, ru(Key::SettingsUpdateNow));
    wait_until(&w, 20.0, "ready to install", || matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_)));
    assert!(has(&host_v, ru(Key::SettingsRestartNow)), "«Перезапустить» not shown");
    assert_fits(&host_v, MIN, "updates ready");
    click_text(&w, ru(Key::SettingsRestartNow));
    wait_until(&w, 5.0, "restart", || host.terminated.load(Ordering::SeqCst));

    // Auto-update toggle through the updater (persists the 1.x key).
    click(&w, row_control(&host_v, ru(Key::SettingsAutoUpdate), MIN.width));
    assert!(svc.auto_update(), "auto-update toggle did not reach the updater");
    assert_eq!(host.bool(&config.keys.auto_update), Some(true));
    drop(w);

    // Feed failure → «Не удалось загрузить» + «Повторить».
    let svc2 = UpdaterService::new(host.clone(), config.clone(), timings, Arc::new(|_| kit_platform::main_thread::run_on_main(kit_ui::invalidate)));
    *r.host.updater.borrow_mut() = Some(svc2.clone());
    routes.lock().unwrap().insert(FEED_PATH.into(), (500, b"oops".to_vec()));
    let (host_f, w) = open(&r, SettingsTab::Updates, MIN);
    click_text(&w, ru(Key::SettingsCheckNow));
    wait_until(&w, 10.0, "failed", || matches!(svc2.phase(), UpdaterPhase::Failed(_)));
    assert!(has(&host_f, ru(Key::SettingsRetryUpdate)), "«Повторить» not shown");
    assert_fits(&host_f, MIN, "updates failed");
    for e in std::fs::read_dir(std::env::temp_dir()).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(&config.temp_prefix) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// A speech service over `root` with the fixture mic; `download_base` = the mock model host.
fn speech_service(root: &Path, download_base: Option<String>) -> SpeechService {
    SpeechService::with_backends(
        kit_asr::AsrConfig {
            locations: kit_asr::ModelLocations::rooted(root),
            tinyasr_helper: sage_speech::SAGE_TINYASR_HELPER,
            download_base,
        },
        SpeechPrefs::App,
        SpeechBackends::fixture(sage_speech::FixtureSource::factory(sage_speech::testing::tone(0.5, 0.1), None)),
    )
}

/// Any text on screen containing `s`.
fn shows(host: &Host, s: &str) -> bool {
    host.texts().iter().any(|(t, _)| t.contains(s))
}

/// The trash button at the right end of the `title` model row → confirm «Удалить».
fn delete_row(host: &Host, w: &TestWindow, title: &str) {
    let name = host.frame_of_text(title).unwrap();
    let trash = (0..200)
        .map(|i| Point::new(MIN.width - 2.0 - i as f64 * 2.0, name.min_y() + 20.0))
        .find(|p| host.hit_target_at(*p).as_deref() == Some("button"))
        .unwrap_or_else(|| panic!("trash button on the {title} row"));
    click(w, trash);
    assert!(has(host, &format!("«{title}»")), "delete confirmation not shown");
    let confirm = host.frames_of_text(ru(Key::CommonDelete)).into_iter().max_by(|a, b| a.max_y().total_cmp(&b.max_y())).unwrap();
    click(w, Point::new(confirm.mid_x(), confirm.mid_y()));
}

/// Речь: installed GigaAM → «Выбрать» selects it; «Без голосового ввода» → Off; sizes in the UI
/// language; delete asks first and removes the files; Intel: TinyASR dimmed «Только для Apple
/// Silicon» without actions, GigaAM recommended.
fn speech_rows() {
    let sb = Sandbox::new("speech");
    sage_speech::testing::install_giga(&sb.0).unwrap();
    let speech = || speech_service(&sb.0, None);
    Settings.defaults().remove(sage_core::keys::SPEECH_MODEL);
    lang(AppLanguage::Ru);
    kit_platform::hw::with_apple_silicon(true, || {
        let svc = speech();
        let r = rig(Some(svc.clone()));
        let (host, w) = open(&r, SettingsTab::Speech, MIN);
        assert!(has(&host, "TinyASR") && has(&host, "GigaAM v3"));
        assert!(has(&host, ru(Key::SettingsDownload)), "TinyASR (absent) offers «Скачать»");
        click(&w, button_near(&host, ru(Key::SettingsUse), "GigaAM v3"));
        assert_eq!(svc.selection(), Selection::Model(kit_asr::TranscriptionCatalog::GIGAAM_ID));
        wait_until(&w, 2.0, "«Выбрана»", || has(&host, ru(Key::SettingsSelected)));
        assert!(svc.available(), "mic must be available with GigaAM selected + installed");
        // No voice input.
        click(&w, button_near(&host, ru(Key::SettingsUse), ru(Key::ModelsWhisperNone)));
        assert_eq!(svc.selection(), Selection::Off);
        wait_until(&w, 2.0, "«Выбрано»", || has(&host, ru(Key::SettingsSelectedOff)));
        for l in [AppLanguage::Ru, AppLanguage::En] {
            lang(l);
            w.pump(0.2);
            assert_fits(&host, MIN, &format!("speech {l:?}"));
            // TinyASR (absent) shows its size in the app language, whatever the system locale.
            let size = sage_core::formatting::file_size(37_000_000, l);
            assert!(texts(&host).contains(&size), "{l:?}: no «{size}» on TinyASR: {:?}", texts(&host));
        }
        lang(AppLanguage::Ru);
        w.pump(0.2);
        assert!(shows(&host, "37 МБ") && !shows(&host, " MB"), "ru UI must read «МБ»: {:?}", texts(&host));
        // Delete GigaAM: trash → confirm dialog → «Удалить».
        delete_row(&host, &w, "GigaAM v3");
        wait_until(&w, 5.0, "GigaAM deleted", || svc.rows().models.iter().all(|m| m.state == sage_speech::RowState::Absent));
        assert!(!sb.0.join("models/gigaam").join(kit_asr::TranscriptionCatalog::GIGAAM_ID).join("tokens.txt").exists());
        assert!(!has(&host, "«GigaAM v3»"), "dialog still shown");
    });
    kit_platform::hw::with_apple_silicon(false, || {
        Settings.defaults().remove(sage_core::keys::SPEECH_MODEL);
        let r = rig(Some(speech()));
        let (host, _w) = open(&r, SettingsTab::Speech, MIN);
        assert!(has(&host, ru(Key::SpeechAppleSiliconOnly)), "Intel: TinyASR not marked «Только для Apple Silicon»");
        let tiny = host.frame_of_text("TinyASR").unwrap();
        let rec = host.frame_of_text(ru(Key::ModelsRecommended)).unwrap();
        assert!((rec.mid_y() - host.frame_of_text("GigaAM v3").unwrap().mid_y()).abs() < 12.0, "«Рекомендуем» not on GigaAM");
        let tiny_buttons = host.button_frames().into_iter().filter(|b| (b.mid_y() - tiny.mid_y()).abs() < 30.0).count();
        assert_eq!(tiny_buttons, 0, "Intel: TinyASR must have no actions");
        fits_everywhere(&r, SettingsTab::Speech, "speech intel");
    });
}

/// Local stand-in for HuggingFace (`AsrConfig::download_base`): `/{file}` → bytes for the four
/// GigaAM files. While `hold` is set, `/encoder.int8.onnx` trickles a 200 MB body (64 KB / 20 ms) so the
/// row stays in flight until cancelled. Returns the base URL and the request count.
fn model_server(hold: Arc<AtomicBool>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (hold, hits) = (hold.clone(), h.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    return;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                hits.fetch_add(1, Ordering::SeqCst);
                let size = match path.as_str() {
                    "/encoder.int8.onnx" => 3_000_000,
                    "/decoder.onnx" | "/joiner.onnx" => 400_000,
                    "/tokens.txt" => 4_000,
                    _ => {
                        let _ = stream.write_all(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                };
                let slow = path == "/encoder.int8.onnx" && hold.load(Ordering::SeqCst);
                let total = if slow { 200_000_000 } else { size };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n");
                if stream.write_all(head.as_bytes()).is_err() {
                    return;
                }
                let chunk = vec![7u8; 64 * 1024];
                let mut sent = 0usize;
                while sent < total {
                    if slow {
                        if !hold.load(Ordering::SeqCst) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let n = chunk.len().min(total - sent);
                    if stream.write_all(&chunk[..n]).is_err() {
                        return;
                    }
                    sent += n;
                }
            });
        }
    });
    (base, hits)
}

/// Речь against a local mock model host: GigaAM «Скачать» → in-flight «Скачивается · … из 230 МБ»
/// (en «Downloading · … of 230 MB», honest bytes, fits) → «Отменить» drops the partial folder → «Скачать»
/// again completes (all files on disk, «Выбрать» offered) → delete with confirmation removes them.
fn speech_download_cancel_delete() {
    let sb = Sandbox::new("speech-dl");
    let hold = Arc::new(AtomicBool::new(true));
    let (base, hits) = model_server(hold.clone());
    Settings.defaults().remove(sage_core::keys::SPEECH_MODEL);
    lang(AppLanguage::Ru);
    kit_platform::hw::with_apple_silicon(true, || {
        let svc = speech_service(&sb.0, Some(base.clone()));
        let giga = kit_asr::TranscriptionCatalog::GIGAAM_ID;
        let dir = sb.0.join("models/gigaam").join(giga);
        let state = || svc.rows().models.into_iter().find(|m| m.spec.id == giga).unwrap().state;
        let r = rig(Some(svc.clone()));
        let (host, w) = open(&r, SettingsTab::Speech, MIN);
        let total = |l| sage_core::formatting::file_size(230_000_000, l);
        assert!(texts(&host).contains(&total(AppLanguage::Ru)), "GigaAM size «{}» missing: {:?}", total(AppLanguage::Ru), texts(&host));

        // Download → in flight; the status follows the UI language.
        click(&w, button_near(&host, ru(Key::SettingsDownload), "GigaAM v3"));
        wait_until(&w, 10.0, "in-flight bytes", || matches!(state(), sage_speech::RowState::Downloading { done, .. } if done > 0));
        for l in [AppLanguage::Ru, AppLanguage::En] {
            lang(l);
            let head = tr(l, Key::SettingsDownloadingOf).split('{').next().unwrap().to_owned();
            let suffix = format!(" {}", total(l));
            let unit = if l == AppLanguage::Ru { "МБ" } else { "MB" };
            wait_until(&w, 3.0, "progress text", || {
                texts(&host).iter().any(|s| s.starts_with(&head) && s.ends_with(&suffix) && s.matches(unit).count() == 2)
            });
            assert_fits(&host, MIN, &format!("speech downloading {l:?}"));
        }
        lang(AppLanguage::Ru);
        w.pump(0.3);
        assert!(!shows(&host, " MB"), "ru UI shows «MB»: {:?}", texts(&host));

        // Cancel → partial folder gone, «Скачать» on both rows again.
        click(&w, button_near(&host, ru(Key::CommonCancel), "GigaAM v3"));
        wait_until(&w, 5.0, "cancelled", || state() == sage_speech::RowState::Absent);
        assert!(!dir.exists(), "partial GigaAM folder left after cancel");
        wait_until(&w, 2.0, "«Скачать» after cancel", || host.frames_of_text(ru(Key::SettingsDownload)).len() == 2);

        // Download to the end.
        hold.store(false, Ordering::SeqCst);
        click(&w, button_near(&host, ru(Key::SettingsDownload), "GigaAM v3"));
        wait_until(&w, 20.0, "GigaAM downloaded", || state() == sage_speech::RowState::Ready);
        for f in kit_asr::GigaAMFiles::NAMES {
            assert!(dir.join(f).is_file(), "{f} not on disk");
        }
        assert_eq!(std::fs::metadata(dir.join("encoder.int8.onnx")).unwrap().len(), 3_000_000);
        assert!(hits.load(Ordering::SeqCst) >= 5, "mock host not used");
        wait_until(&w, 2.0, "«Выбрать» on GigaAM", || {
            let a = host.frame_of_text("GigaAM v3").unwrap();
            host.frames_of_text(ru(Key::SettingsUse)).iter().any(|r| (r.mid_y() - a.mid_y()).abs() < 40.0)
        });

        // Delete with confirmation.
        delete_row(&host, &w, "GigaAM v3");
        wait_until(&w, 5.0, "GigaAM deleted", || state() == sage_speech::RowState::Absent);
        assert!(!dir.join("tokens.txt").exists(), "files left after delete");
    });
    Settings.defaults().remove(sage_core::keys::SPEECH_MODEL);
}

/// An `EngineStore` over the real catalog (models under `root`, no HF host) and the kit-cloud mock,
/// with a DeepSeek key accepted by the mock; the ИИ cards for [`SettingsDeps::ai_cards`].
fn ai_store(root: &Path) -> (EngineStore, MockServer, Rc<dyn Fn() -> Vec<Vec<sage_app::ui::settings::chrome::CardItem>>>) {
    let mock = MockServer::start(MockScript::default()).unwrap();
    let models = ModelsService::new(ModelsConfig { root: root.join("models"), endpoint: "http://127.0.0.1:9".into(), catalog: sage_ai::models::catalog::all() });
    let store = EngineStore::new(EngineConfig {
        defaults: kit_platform::prefs::standard(),
        secrets: sage_core::secrets::shared(),
        client: mock.client(),
        models,
    });
    let s = store.clone();
    std::thread::spawn(move || s.set_key(kit_cloud::CloudProvider::DeepSeek, "sk-settings-test-3f2a", &CancelToken::new()))
        .join()
        .unwrap()
        .expect("mock accepts the key");
    let ui = EngineUi::new(store.clone(), Rc::new(|_| {}));
    (store, mock, Rc::new(move || engine_settings_section(&ui)))
}

/// ИИ: SageEngines' section (engine tiles · models on this Mac · cloud keys) inside the Settings page —
/// real catalog, the kit-cloud mock for the key — reached from the tab strip within the budget, fits
/// in ru + en, sizes in the UI language (its own flows are covered by `engine_ui`).
fn ai_tab_integration() {
    let sb = Sandbox::new("ai");
    let (store, _mock, cards) = ai_store(&sb.0);
    let mut r = rig(None);
    r.deps.ai_cards = Some(cards);
    lang(AppLanguage::Ru);
    let (host, w) = open(&r, SettingsTab::General, MIN);
    let tabs = [(SettingsTab::Ai, ru(Key::SettingsEngineTitle)), (SettingsTab::General, ru(Key::SettingsSpellcheck))];
    let times = time_switches(&r, &host, &w, &tabs, 10);
    println!("  ИИ tab switch (main thread, 674×576):");
    println!("  {}", times[0].row());
    let title = tab_titles(AppLanguage::Ru).into_iter().find(|(t, _)| *t == SettingsTab::Ai).unwrap().1;
    click_text(&w, title);
    assert!(has(&host, ru(Key::SettingsEngineLocalModels)), "ИИ: local models missing");
    assert!(has(&host, "GLM") && has(&host, "DeepSeek") && has(&host, tr(AppLanguage::Ru, Key::EngineLocal)), "ИИ: engine tiles missing");
    // At minimum height the cloud form is below the viewport. Reach it the
    // way a user would and check that scrolling back restores the model rows.
    let mid = Point::new(MIN.width * 0.5, MIN.height * 0.5);
    assert!(w.driver().scroll(mid, 0.0, 900.0));
    w.pump(0.15);
    let cloud = host.frame_of_text(ru(Key::SettingsEngineCloud)).expect("ИИ: cloud card missing after scroll");
    assert!(cloud.mid_y() > 0.0 && cloud.mid_y() < MIN.height, "cloud title offscreen {cloud:?}");
    assert!(w.driver().scroll(mid, 0.0, -900.0));
    w.pump(0.15);
    assert!(has(&host, ru(Key::SettingsEngineTitle)), "ИИ: tiles missing after scrolling back");
    // Model sizes follow the app language: ru «1,75 ГБ», en «1.75 GB» (whatever the system locale).
    for l in [AppLanguage::Ru, AppLanguage::En] {
        lang(l);
        w.pump(0.2);
        let sizes: Vec<String> = sage_ai::models::catalog::all().iter().map(|m| sage_core::formatting::file_size(m.size_bytes as i64, l)).collect();
        let shown = sizes.iter().filter(|s| shows(&host, s)).count();
        assert!(shown >= 2, "{l:?}: model sizes {sizes:?} not shown: {:?}", texts(&host));
        let foreign = if l == AppLanguage::Ru { " GB" } else { " ГБ" };
        assert!(!shows(&host, foreign), "{l:?}: «{foreign}» on the ИИ tab: {:?}", texts(&host));
    }
    lang(AppLanguage::Ru);
    w.pump(0.2);
    assert_switch_budget(&times[..1]);
    drop(w);
    fits_everywhere(&r, SettingsTab::Ai, "ai");
    store.remove_key(kit_cloud::CloudProvider::DeepSeek);
    Settings.defaults().remove(sage_core::keys::AI_ENGINE);
}

/// О программе fits and shows the version line.
fn about_fits() {
    let r = rig(None);
    fits_everywhere(&r, SettingsTab::About, "about");
    lang(AppLanguage::Ru);
    let (host, _w) = open(&r, SettingsTab::About, MIN);
    let version = format!("{} {}", ru(Key::SettingsVersion), sage_core::APP_VERSION);
    assert!(host.texts().iter().any(|(s, _)| s.starts_with(&version)), "version line missing: {:?}", texts(&host));
    // The tab strip itself fits in both languages at the minimum width.
    for l in [AppLanguage::Ru, AppLanguage::En] {
        lang(l);
        let (host, _w) = open(&r, SettingsTab::About, MIN);
        for (_, title) in tab_titles(l) {
            assert!(has(&host, title), "tab «{title}» missing");
        }
        assert_fits(&host, MIN, &format!("tab strip {l:?}"));
    }
    lang(AppLanguage::Ru);
}

fn clear_suite() {
    let _ = Command::new("/usr/bin/defaults").args(["delete", SUITE]).output();
    if let Some(home) = std::env::var_os("HOME") {
        let _ = std::fs::remove_file(Path::new(&home).join("Library/Preferences").join(format!("{SUITE}.plist")));
    }
}

/// Visual check against the approved mockup: with `SAGE_SETTINGS_SHOTS=<dir>`, writes every tab
/// (ru/en × dark/light) at the minimum size and full height as PNGs (2×). No-op otherwise.
fn shots() {
    let Some(dir) = std::env::var_os("SAGE_SETTINGS_SHOTS").map(PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let sb = Sandbox::new("shots");
    sage_speech::testing::install_giga(&sb.0).unwrap();
    Settings.defaults().remove(sage_core::keys::SPEECH_MODEL);
    let speech = speech_service(&sb.0, None);
    Settings.set_vault(&PathBuf::from(std::env::var("HOME").unwrap()).join("Documents/notes"));
    let mut r = rig(Some(speech));
    let (store, _mock, cards) = ai_store(&sb.0);
    r.deps.ai_cards = Some(cards);
    for dark in [true, false] {
        let p = if dark { ThemePalette::dark(AccentPreset::GREEN) } else { ThemePalette::light(AccentPreset::GREEN) };
        set_palette(p);
        Settings.set_theme_mode(if dark { AppTheme::Dark } else { AppTheme::Light });
        for l in [AppLanguage::Ru, AppLanguage::En] {
            lang(l);
            for tab in SettingsTab::ALL {
                r.tab.set(tab);
                let scheme = if dark { ColorScheme::Dark } else { ColorScheme::Light };
                let opts = SnapshotOptions { proposal: Some(Size::new(MIN.width, 1300.0)), scale: 2.0, color_scheme: scheme, time: None };
                let img = snapshot(settings_view(&r.deps, &r.tab), &opts).expect("snapshot");
                let name = format!("{}-{}-{}.png", if dark { "dark" } else { "light" }, tab.raw(), if l == AppLanguage::Ru { "ru" } else { "en" });
                img.write_png(&dir.join(name)).unwrap();
            }
        }
    }
    set_palette(ThemePalette::dark(AccentPreset::GREEN));
    lang(AppLanguage::Ru);
    store.remove_key(kit_cloud::CloudProvider::DeepSeek);
    Settings.defaults().remove(sage_core::keys::AI_ENGINE);
    println!("  shots → {}", dir.display());
}

fn main() {
    // SAFETY: single-threaded at this point (before any service thread starts).
    unsafe { std::env::set_var("SAGE_DEFAULTS_SUITE", SUITE) };
    clear_suite();
    sage_core::test_support::install_identity();
    sage_core::secrets::install();
    SageFonts::register().expect("fonts");
    sage_bench::use_interactive_qos();
    set_palette(ThemePalette::dark(AccentPreset::GREEN));
    let filter = std::env::args().skip(1).find(|a| !a.starts_with('-'));
    let tests: Vec<(&str, fn())> = vec![
        ("tabs_switch_fast", tabs_switch_fast),
        ("general_rows", general_rows),
        ("appearance_rows", appearance_rows),
        ("git_connect_sync_disconnect", git_connect_sync_disconnect),
        ("updates_states", updates_states),
        ("speech_rows", speech_rows),
        ("speech_download_cancel_delete", speech_download_cancel_delete),
        ("about_fits", about_fits),
        ("ai_tab_integration", ai_tab_integration),
        ("shots", shots),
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
    clear_suite();
    if !failed.is_empty() {
        eprintln!("failed: {failed:?}");
        std::process::exit(1);
    }
}

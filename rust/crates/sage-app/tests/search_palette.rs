//! W04 search palette — offscreen interaction tests (harness = false, main thread). A temp vault +
//! the real `SearchIndex`, the palette overlay in a `TestWindow` (never ordered in, never key for
//! the window server), driven with `kit_ui::testing::events` (typing, ↑/↓/↩/⌘↩/Esc, clicks).
//! After every step: the app never activated, no window became key, nothing of ours is on a display.
//! Defaults go to a scratch suite that is deleted at the end.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use chrono::{FixedOffset, TimeZone};
use kit_platform::http::CancelToken;
use kit_ui::prelude::*;
use kit_ui::testing::{TestWindow, park, pump};
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use sage_app::ui::search::rank::{self, NameCache, RowKind};
use sage_app::ui::search::{PaletteActions, SearchPalette, search_overlay};
use sage_core::localization::{AppLanguage, set_language};
use sage_core::settings::Settings;
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, Vault};

const SUITE: &str = "dev.kslive.kit.tests.sage-search-palette";
const SIZE: Size = Size { width: 1180.0, height: 760.0 };

/// `kind:path` of every action the palette asked the app to perform.
type Log = Rc<RefCell<Vec<String>>>;

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn fixture() -> PathBuf {
    let root = std::env::temp_dir().join(format!("sage-search-palette-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    write(&root, "a.md", "# A\n\nall about git and commits");
    write(&root, "b.md", "cooking recipes");
    write(&root, "Roadmap.md", "no keyword here");
    write(&root, "Work/Meetings/2026-12-11 Встреча с командой.md", "обсуждение релиза");
    write(&root, "Work/Планы/План на квартал.md", "цели и сроки");
    write(&root, "Archive/old.md", "старое");
    for i in 0..24 {
        write(&root, &format!("Bulk/common {i:02}.md"), &format!("shared marker text number {i}"));
    }
    root
}

/// The app never activates, nothing is key, nothing of ours is on a display.
fn guard(step: &str) {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    assert!(!app.isActive(), "{step}: the app became active");
    assert!(app.keyWindow().is_none(), "{step}: a window became key");
    for w in app.windows().iter() {
        if let Some(ws) = park::ws_window(w.windowNumber()) {
            assert!(!ws.on_a_display(), "{step}: window {} on a display: {ws:?}", w.class().name().to_string_lossy());
        }
    }
}

fn wait_until(what: &str, f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        pump(0.02);
    }
    pump(0.03);
}

fn titles(p: &SearchPalette) -> Vec<String> {
    p.rows().iter().map(|r| r.title.clone()).collect()
}

fn capture(host: &Host, name: &str) {
    let Some(dir) = std::env::var_os("SAGE_SEARCH_FRAMES").map(PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let scale = host.ns_view().window().unwrap().backingScaleFactor();
    kit_ui::testing::capture_presentation(host, scale).unwrap().write_png(&dir.join(format!("{name}.png"))).unwrap();
    std::fs::write(dir.join(format!("{name}.txt")), format!("scale={scale}\n{:#?}", host.texts())).unwrap();
}

struct T {
    palette: SearchPalette,
    log: Log,
    host: Host,
    passed: u32,
}

impl T {
    fn ok(&mut self, step: &str) {
        pump(0.02);
        guard(step);
        assert_eq!(kit_ui::guard::contained_panics(), 0, "{step}: contained panics");
        println!("test search_palette::{step} ... ok");
        self.passed += 1;
    }

    fn take_log(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    /// Opens the palette and waits for «Recent» + focus.
    fn open(&self, w: &TestWindow) {
        self.palette.open();
        wait_until("panel", || self.host.frame_of_text("ESC").is_some());
        wait_until("focus", || w.driver().first_responder_class().as_deref() == Some("NSTextView"));
    }

    fn center_of(&self, text: &str) -> Point {
        let r = self.host.frame_of_text(text).unwrap_or_else(|| panic!("no text {text:?}"));
        Point::new(r.mid_x(), r.mid_y())
    }
}

fn main() {
    let _mtm = MainThreadMarker::new().expect("run with harness = false (main thread)");
    kit_platform::identity::install_for_tests();
    // SAFETY: single-threaded at this point (no worker started yet).
    unsafe { std::env::set_var("KIT_DEFAULTS_SUITE", SUITE) };
    set_language(AppLanguage::En);

    let root = fixture();
    let vault = Vault::open(&root).expect("open vault");
    assert!(vault.wait_ready(Duration::from_secs(10)));
    let index = SearchIndex::build_blocking(&vault);
    let vroot = vault.root().to_path_buf();
    Settings.set_search_recents(&[vroot.join("b.md").to_string_lossy().into_owned(), vroot.join("a.md").to_string_lossy().into_owned()]);

    // Pure composition with a fixed clock: dates, fuzzy names, folders (no UI).
    {
        let mut names = NameCache::default();
        names.sync(&vault.snapshot());
        let now = FixedOffset::east_opt(3 * 3600).unwrap().with_ymd_and_hms(2026, 12, 12, 10, 0, 0).unwrap();
        let cancel = CancelToken::new();
        let compose = |q: &str| rank::compose(&index, &names, q, now, &cancel);
        let yesterday = compose("вчера");
        assert!(yesterday.iter().any(|r| r.title == "2026-12-11 Встреча с командой" && r.snippet == "2026-12-11"), "{yesterday:?}");
        // Every fixture note was modified this month: the month fills the 20-row cap, newest first.
        let dec = compose("за декабрь");
        assert_eq!(dec.len(), 20);
        assert!(dec.iter().all(|r| r.snippet.starts_with("2026-12-")), "{dec:?}");
        let fuzzy = compose("rdmp");
        assert_eq!(fuzzy.first().map(|r| (r.title.as_str(), r.snippet.as_str())), Some(("Roadmap", "no keyword here")));
        let typo = compose("встерча");
        assert_eq!(typo.first().map(|r| r.title.as_str()), Some("2026-12-11 Встреча с командой"));
        let words = compose("квартал план");
        assert_eq!(words.first().map(|r| r.title.as_str()), Some("План на квартал"));
        let folder = compose("archive");
        assert_eq!(folder.first().map(|r| (r.kind, r.path.as_str(), r.folder.as_str())), Some((RowKind::Folder, "Archive", "/")));
        // 1.1.0 rows stay first and unchanged; at most 20 rows.
        let git = compose("git");
        assert_eq!(git.first().map(|r| (r.title.as_str(), r.snippet.as_str(), r.folder.as_str())), Some(("a", "…A all about git and commits…", "/")));
        assert_eq!(compose("marker").len(), 20);
        assert!(compose("zzzzz").is_empty());
        println!("test search_palette::compose_dates_fuzzy_folders ... ok");
    }

    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let (l1, l2, l3) = (log.clone(), log.clone(), log.clone());
    let actions = PaletteActions {
        open_note: Rc::new(move |p: RelPath| l1.borrow_mut().push(format!("open:{}", p.as_str()))),
        reveal: Rc::new(move |p: RelPath| l2.borrow_mut().push(format!("reveal:{}", p.as_str()))),
        ask: Rc::new(move |q: String| l3.borrow_mut().push(format!("ask:{q}"))),
    };
    let open = State::new(false);
    let palette = SearchPalette::new(index.clone(), vault.clone(), open.clone(), actions);
    let pal = palette.clone();
    let host = Host::new(move || {
        ZStack::new(views![Color::hex("#08090A"), search_overlay(&pal)]).into_view()
    });
    let w = TestWindow::new(&host, SIZE);
    w.set_key_for_test(true);
    let mut t = T { palette: palette.clone(), log, host: host.clone(), passed: 0 };

    // Closed: nothing drawn.
    assert!(t.host.frame_of_text("ESC").is_none());
    t.ok("closed_draws_nothing");

    // Open: fade in (opacity animation), recents = stored recents, field focused.
    t.palette.open();
    t.host.render_now();
    let anims = kit_ui::testing::animated_layers(&t.host.ns_view());
    assert!(anims.iter().any(|a| a.contains("opacity")), "fade-in: {anims:?}");
    t.open(&w);
    assert!(t.host.frame_of_text("RECENT").is_some());
    wait_until("recents", || titles(&t.palette) == ["b", "a"]);
    assert!(t.host.frame_of_text("Ask the local AI across all notes").is_some(), "ask row (empty query)");
    let recent_footer = t.center_of("Ask the local AI across all notes").y;
    t.ok("open_recents_focus_fade");

    // Keep the list in place while the first query runs. A prepared recent
    // cannot be opened as a result of a search that has not finished yet.
    assert!(w.type_text("git"));
    assert!(t.palette.is_loading());
    assert_eq!(titles(&t.palette), ["b", "a"]);
    t.palette.submit();
    assert!(t.palette.is_open() && t.take_log().is_empty());
    t.host.render_now();
    assert!(t.host.frame_of_text("SEARCHING…").is_some(), "{:?}", t.host.texts().iter().map(|x| &x.0).collect::<Vec<_>>());
    assert!((recent_footer - t.center_of("Ask Sage: «git»").y).abs() <= 1.0, "ask row jumped on first input");
    wait_until("results", || !t.palette.is_loading());
    assert_eq!(titles(&t.palette), ["a"]);
    assert!(t.host.frame_of_text("RESULTS").is_some());
    assert!(t.host.frame_of_text("Ask Sage: «git»").is_some());
    t.ok("type_searching_results");
    capture(&t.host, "short");

    // Refinements leave the previous list in place, but never activate stale results.
    t.palette.set_query("gitX".into());
    t.host.render_now();
    assert!(t.palette.is_loading());
    assert!(t.host.frame_of_text("SEARCHING…").is_some());
    let old = t.palette.rows()[0].clone();
    t.palette.submit();
    t.palette.activate(&old);
    t.palette.reveal(&old);
    assert!(t.palette.is_open());
    t.palette.set_query("git".into());
    wait_until("refined", || !t.palette.is_loading());
    assert_eq!(titles(&t.palette), ["a"]);
    t.ok("stale_rows_are_not_actionable");

    // ↓ moves onto the ask row (clamped), ↑ back, ↩ opens the note and closes.
    assert!(w.key(Key::DownArrow, Modifiers::NONE));
    assert!(w.key(Key::DownArrow, Modifiers::NONE));
    assert_eq!(t.palette.selected(), 1, "clamped at the ask row");
    assert!(w.key(Key::UpArrow, Modifiers::NONE));
    assert!(w.key(Key::UpArrow, Modifiers::NONE));
    assert_eq!(t.palette.selected(), 0);
    assert!(w.key(Key::Return, Modifiers::NONE));
    pump(0.05);
    assert_eq!(t.take_log(), ["open:a.md"]);
    assert!(!open.get(), "closed after open");
    wait_until("overlay gone", || t.host.frame_of_text("ESC").is_none());
    t.ok("arrows_return_open_note");

    // Reopen: clean state (1.1.0 builds a fresh SearchView), ↩ on the ask row asks with the query.
    t.open(&w);
    assert_eq!(t.palette.query(), "");
    assert!(w.type_text("  roadmap "));
    wait_until("results", || !t.palette.is_loading());
    assert_eq!(titles(&t.palette).first().map(String::as_str), Some("Roadmap"));
    assert!(w.key(Key::DownArrow, Modifiers::NONE));
    assert!(w.key(Key::Return, Modifiers::NONE));
    pump(0.05);
    assert_eq!(t.take_log(), ["ask:roadmap"]);
    t.ok("reopen_clean_return_on_ask_row");

    // Empty query + ↩ on the ask row → ask("") (shell opens the vault chat).
    t.open(&w);
    wait_until("recents", || !titles(&t.palette).is_empty());
    for _ in 0..3 {
        w.key(Key::DownArrow, Modifiers::NONE);
    }
    assert!(w.key(Key::Return, Modifiers::NONE));
    pump(0.05);
    assert_eq!(t.take_log(), ["ask:"]);
    t.ok("empty_query_asks_vault_chat");

    // Folder row: ↩ reveals the folder; ⌘↩ on a note reveals its folder.
    t.open(&w);
    assert!(w.type_text("archive"));
    wait_until("results", || !t.palette.is_loading());
    let rows = t.palette.rows();
    assert_eq!(rows.first().map(|r| (r.kind, r.title.as_str())), Some((RowKind::Folder, "Archive")));
    assert!(w.key(Key::Return, Modifiers::NONE));
    pump(0.05);
    assert_eq!(t.take_log(), ["reveal:Archive"]);
    t.open(&w);
    assert!(w.type_text("встерча"));
    wait_until("results", || !t.palette.is_loading());
    assert_eq!(titles(&t.palette).first().map(String::as_str), Some("2026-12-11 Встреча с командой"));
    assert!(w.key(Key::Return, Modifiers::COMMAND), "⌘↩ shortcut");
    pump(0.05);
    assert_eq!(t.take_log(), ["reveal:Work/Meetings"]);
    t.ok("folder_row_and_cmd_return_reveal");

    // Clicks: a row opens, its folder chip reveals, the ask row asks, the scrim closes.
    t.open(&w);
    assert!(w.type_text("git"));
    wait_until("results", || !t.palette.is_loading());
    w.click(t.center_of("a"));
    pump(0.05);
    assert_eq!(t.take_log(), ["open:a.md"]);
    t.open(&w);
    assert!(w.type_text("план"));
    wait_until("results", || !t.palette.is_loading());
    w.click(t.center_of("Work/Планы"));
    pump(0.05);
    assert_eq!(t.take_log(), ["reveal:Work/Планы"]);
    t.open(&w);
    assert!(w.type_text("git"));
    wait_until("results", || !t.palette.is_loading());
    w.click(t.center_of("Ask Sage: «git»"));
    pump(0.05);
    assert_eq!(t.take_log(), ["ask:git"]);
    t.open(&w);
    w.click(Point::new(20.0, 20.0));
    pump(0.05);
    assert!(!open.get(), "scrim click closes");
    assert!(t.take_log().is_empty());
    t.ok("clicks_row_chip_ask_scrim");

    // Esc closes; no results state.
    t.open(&w);
    assert!(w.type_text("zzzzz"));
    wait_until("results", || !t.palette.is_loading());
    assert!(t.host.frame_of_text("No results").is_some());
    let before = t.center_of("Ask Sage: «zzzzz»").y;
    assert!(w.type_text("z"));
    t.host.render_now();
    assert!(t.palette.is_loading());
    let pending = t.center_of("Ask Sage: «zzzzzz»").y;
    assert!((before - pending).abs() <= 1.0, "empty list jumped during refinement: {before} → {pending}");
    wait_until("another miss", || !t.palette.is_loading());
    assert!((pending - t.center_of("Ask Sage: «zzzzzz»").y).abs() <= 1.0);
    t.ok("refine_empty_list_without_resizing");
    assert!(w.key(Key::Escape, Modifiers::NONE));
    pump(0.05);
    assert!(!open.get(), "Esc closes");
    t.ok("no_results_and_esc");

    // 20-row cap; keyboard selection scrolls the list (the selected row stays inside the 420 pt list).
    t.open(&w);
    assert!(w.type_text("marker"));
    wait_until("results", || !t.palette.is_loading());
    assert_eq!(t.palette.rows().len(), 20);
    capture(&t.host, "list");
    let list_bottom = t.host.frame_of_text("RESULTS").unwrap().min_y() + 420.0;
    for _ in 0..14 {
        assert!(w.key(Key::DownArrow, Modifiers::NONE));
    }
    pump(0.1);
    let sel = t.host.frame_of_text("common 14").expect("row 14");
    assert!(sel.max_y() <= list_bottom + 1.0, "selected row visible: {sel:?} bottom {list_bottom}");
    let old = t.palette.rows()[14].clone();
    t.palette.set_query("git".into());
    wait_until("refined after scrolling", || !t.palette.is_loading());
    assert_eq!(t.palette.selected(), 0);
    assert_eq!(titles(&t.palette), ["a"]);
    assert!(t.host.frame_of_text("a").is_some());
    t.palette.activate(&old);
    t.palette.reveal(&old);
    assert!(t.palette.is_open(), "a delayed mouse-up cannot activate a row from an old search");
    assert!(w.key(Key::Escape, Modifiers::NONE));
    t.ok("cap_20_and_scroll_follows_selection");

    // Typing while a search is in flight: only the newest query lands.
    t.open(&w);
    assert!(w.type_text("g"));
    pump(0.1);
    assert!(w.type_text("it"));
    wait_until("results", || !t.palette.is_loading());
    assert_eq!(t.palette.query(), "git");
    assert_eq!(titles(&t.palette), ["a"]);
    assert!(w.key(Key::Escape, Modifiers::NONE));
    t.ok("stale_queries_dropped");

    let passed = t.passed + 1;
    host.close();
    drop(w);
    drop(t);
    drop(palette);
    // Cleanup: scratch defaults suite + temp vault.
    kit_platform::prefs::standard().remove(sage_core::keys::SEARCH_RECENTS);
    let _ = std::process::Command::new("/usr/bin/defaults").args(["delete", SUITE]).output();
    if let Some(home) = std::env::var_os("HOME") {
        let _ = std::fs::remove_file(Path::new(&home).join("Library/Preferences").join(format!("{SUITE}.plist")));
    }
    let _ = std::fs::remove_dir_all(&root);
    println!("\ntest result: ok. {passed} passed; 0 failed");
}

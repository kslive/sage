//! Offscreen interaction + perf tests of the shell (W14): sidebar tree, titlebar, toasts, tray, router,
//! deep links, git auto-sync save guard, AI task badges/toasts, render budgets. Parked, never-key windows
//! (`kit_ui::testing::TestWindow`), synthesized events (`testing::events::Driver`), a scratch defaults suite
//! (`SAGE_DEFAULTS_SUITE`, deleted at the end), temp vaults, deletions into a temp trash dir.
//! Main thread, no libtest harness: `cargo test -p sage-app --test shell`.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use kit_ui::host::{record_render_stats, take_render_stats};
use kit_ui::prelude::*;
use kit_ui::testing::TestWindow;
use sage_app::model::{AppModel, AppView, ChatPort, EditorPort, ModelOptions};
use sage_app::services::Services;
use sage_core::chat_model::ChatContext;
use sage_core::settings::Settings;
use sage_core::tasks::{AITaskKey, AITaskPhase, AITaskRoute};
use sage_design::tokens::ThemePalette;
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TrashPolicy, Vault};

const SUITE: &str = "sage-rs-test.SageShell";
const WIN: Size = Size { width: 1180.0, height: 760.0 };

// MARK: - fakes

#[derive(Default)]
struct FakeEditor {
    log: RefCell<Vec<String>>,
    /// Last `set_visible` (kept out of `log`: other tests assert exact call sequences).
    visible: std::cell::Cell<Option<bool>>,
}

impl FakeEditor {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.log.borrow_mut())
    }
    fn push(&self, s: impl Into<String>) {
        self.log.borrow_mut().push(s.into());
    }
}

impl EditorPort for FakeEditor {
    fn view(&self) -> View {
        Color::CLEAR.into_view()
    }
    fn open(&self, note: Option<RelPath>) {
        self.push(format!("open:{}", note.map(|p| p.as_str().to_owned()).unwrap_or_default()));
    }
    fn flush_save(&self) {
        self.push("flush");
    }
    fn on_external_change(&self, p: &RelPath) {
        self.push(format!("external:{p}"));
    }
    fn git_sync_began(&self) {
        self.push("git-began");
    }
    fn git_sync_ended(&self) {
        self.push("git-ended");
    }
    fn set_vault(&self, _v: Option<Vault>) {
        self.push("set-vault");
    }
    fn set_vault_has_notes(&self, _has: bool) {}
    fn set_spellcheck(&self, _on: bool) {}
    fn set_theme(&self, _p: &ThemePalette) {}
    fn invoke_inline_ai(&self) {
        self.push("inline-ai");
    }
    fn ask_in_chat(&self) {
        self.push("ask-in-chat");
    }
    fn flush_all(&self, done: Box<dyn FnOnce()>) {
        self.push("flush-all");
        done();
    }
    fn refresh_strings(&self) {
        self.push("refresh-strings");
    }
    fn is_ready(&self) -> bool {
        true
    }
    fn loaded(&self) -> Option<RelPath> {
        None
    }
    fn text(&self) -> Option<String> {
        None
    }
    fn insert_text(&self, text: &str) {
        self.push(format!("insert:{text}"));
    }
    fn set_visible(&self, on: bool) {
        self.visible.set(Some(on));
    }
}

#[derive(Default)]
struct FakeChat {
    log: RefCell<Vec<String>>,
}

impl ChatPort for FakeChat {
    fn view(&self) -> View {
        Text::new("CHAT-PANEL").into_view()
    }
    fn open_for_scope(&self, ctx: ChatContext) {
        self.log.borrow_mut().push(format!("scope:{}", sage_app::model::chat_key(&ctx)));
    }
    fn ask(&self, q: String) {
        self.log.borrow_mut().push(format!("ask:{q}"));
    }
    fn new_chat(&self) {}
    fn toggle_rail(&self) {}
    fn focus_rail_search(&self) {
        self.log.borrow_mut().push("rail-search".into());
    }
    fn set_vault(&self, _v: Option<(Vault, SearchIndex)>) {}
    fn set_visible(&self, v: bool) {
        self.log.borrow_mut().push(format!("visible:{v}"));
    }
    fn paths_moved(&self, moves: &[(RelPath, RelPath)]) {
        for (a, b) in moves {
            self.log.borrow_mut().push(format!("moved:{a}>{b}"));
        }
    }
    fn send_text(&self, text: String) {
        self.log.borrow_mut().push(format!("send:{text}"));
    }
    fn turn(&self) -> sage_app::model::ChatTurn {
        sage_app::model::ChatTurn::default()
    }
}

// MARK: - fixtures

fn write(root: &Path, rel: &str, text: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

/// Small vault: Alpha/{one,two}.md, Alpha/Sub/deep.md, Beta/three.md, root.md, zeta.md.
fn small_vault(dir: &Path) -> PathBuf {
    let v = dir.join("Vault");
    for (rel, t) in [
        ("Alpha/one.md", "# one"),
        ("Alpha/two.md", "# two"),
        ("Alpha/Sub/deep.md", "# deep"),
        ("Beta/three.md", "# three"),
        ("root.md", "# root"),
        ("zeta.md", "# zeta"),
    ] {
        write(&v, rel, t);
    }
    v
}

/// `folders` folders (top level × 8 subfolders) holding `notes` notes in total.
fn big_vault(dir: &Path, name: &str, folders: usize, notes: usize) -> PathBuf {
    let v = dir.join(name);
    let tops = folders.div_ceil(8);
    let mut paths = Vec::new();
    for t in 0..tops {
        for s in 0..8 {
            if paths.len() + tops >= folders + tops {
                break;
            }
            paths.push(format!("Top {t:03}/Sub {s}"));
        }
    }
    for i in 0..notes {
        let folder = &paths[i % paths.len()];
        write(&v, &format!("{folder}/2026-{:02}-{:02} note {i}.md", i % 12 + 1, i % 28 + 1), "x");
    }
    v
}

struct Env {
    _tmp: tempfile::TempDir,
    trash: PathBuf,
    model: Rc<AppModel>,
    editor: Rc<FakeEditor>,
    chat: Rc<FakeChat>,
    win: TestWindow,
    _host: Host,
}

fn env_with(vault: impl FnOnce(&Path) -> PathBuf) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let root = vault(tmp.path());
    let trash = tmp.path().join("trash");
    fs::create_dir_all(&trash).unwrap();
    // Fresh shell prefs in the scratch suite.
    let d = kit_platform::prefs::standard();
    for k in sage_core::keys::ALL {
        d.remove(k);
    }
    Settings.set_onboarded(true);
    Settings.set_language(sage_core::localization::AppLanguage::En);
    Settings.set_vault(&root);
    let model = AppModel::new(
        Services::default(),
        ModelOptions { git_forced_off: false, system_dark: true, trash: TrashPolicy::Dir(trash.clone()) },
    );
    let editor = Rc::new(FakeEditor::default());
    let chat = Rc::new(FakeChat::default());
    model.install_editor(editor.clone());
    model.install_chat(chat.clone());
    model.start();
    let m = model.clone();
    let host = Host::new(move || sage_app::ui::shell::root_view(&m));
    let win = TestWindow::new(&host, WIN);
    let deadline = Instant::now() + Duration::from_secs(10);
    while model.tree.with(|t| t.generation) == 0 && Instant::now() < deadline {
        win.pump(0.05);
    }
    win.pump(0.1);
    host.render_now();
    Env { _tmp: tmp, trash, model, editor, chat, win, _host: host }
}

fn env() -> Env {
    env_with(small_vault)
}

fn rp(s: &str) -> RelPath {
    RelPath::new(s).unwrap()
}

impl Env {
    fn host(&self) -> &Host {
        self.win.host()
    }
    fn settle(&self) {
        self.win.pump(0.35);
        self.host().render_now();
    }
    fn center_of(&self, text: &str) -> Point {
        // The titlebar can repeat the selected row's label. Locate the file
        // in the tree independently of which surface was painted first.
        let r = self.host().frames_of_text(text).into_iter()
            .min_by(|a, b| a.origin.x.total_cmp(&b.origin.x))
            .unwrap_or_else(|| panic!("no text {text:?}; texts: {:?}", self.texts()));
        Point { x: r.origin.x + r.size.width / 2.0, y: r.origin.y + r.size.height / 2.0 }
    }
    fn texts(&self) -> Vec<String> {
        self.host().texts().into_iter().map(|(s, _)| s).collect()
    }
    fn has_text(&self, t: &str) -> bool {
        self.host().frame_of_text(t).is_some()
    }
    fn click(&self, text: &str) {
        let p = self.center_of(text);
        self.win.driver().click(p);
        self.settle();
    }
    fn click_with(&self, text: &str, m: Modifiers) {
        let p = self.center_of(text);
        self.win.driver().click_with(p, m);
        self.settle();
    }
    fn key(&self, k: Key, m: Modifiers) {
        self.win.driver().key(k, m);
        self.settle();
    }
    fn wait_for(&self, what: &str, f: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.win.pump(0.05);
        }
        self.host().render_now();
    }
}

// MARK: - tests

fn tree_shows_top_level_and_expands() {
    let e = env();
    for t in ["Alpha", "Beta", "root", "zeta"] {
        assert!(e.has_text(t), "{t} visible");
    }
    assert!(!e.has_text("one"), "collapsed folder hides children");
    // Folder note count (recursive) in the status slot.
    assert!(e.has_text("3"), "Alpha count 3: {:?}", e.texts());
    e.click("Alpha");
    assert!(e.model.is_expanded(&rp("Alpha")));
    assert!(e.has_text("one") && e.has_text("two") && e.has_text("Sub"));
    e.click("Alpha");
    assert!(!e.has_text("one"));
}

fn click_opens_note_and_titlebar_crumbs() {
    let e = env();
    e.click("Alpha");
    e.click("Sub");
    e.click("deep");
    assert_eq!(e.model.router.selected.get(), Some(rp("Alpha/Sub/deep.md")));
    assert_eq!(e.model.router.view.get(), AppView::Editor);
    assert!(e.editor.take().contains(&"open:Alpha/Sub/deep.md".to_owned()));
    // Breadcrumbs: Vault / Alpha / Sub / deep.
    for t in ["Vault", "Sub", "deep", "/"] {
        assert!(e.has_text(t), "crumb {t}");
    }
    // Recents: absolute path pushed to sage.search.recents.
    assert!(Settings.search_recents()[0].ends_with("Alpha/Sub/deep.md"));
}

fn multi_select_cmd_and_shift() {
    let e = env();
    e.click("Alpha");
    e.click_with("one", Modifiers::COMMAND);
    e.click_with("Beta", Modifiers::COMMAND);
    assert_eq!(e.model.sidebar.multi.get(), vec![rp("Alpha/one.md"), rp("Beta")]);
    e.click_with("Beta", Modifiers::COMMAND);
    assert_eq!(e.model.sidebar.multi.get(), vec![rp("Alpha/one.md")]);
    // ⇧-click: range from the cursor (Beta) to root.md.
    e.click_with("root", Modifiers::SHIFT);
    let multi = e.model.sidebar.multi.get();
    assert!(multi.contains(&rp("Beta")) && multi.contains(&rp("root.md")), "{multi:?}");
    // Plain click clears the multi-selection.
    e.click("zeta");
    assert!(e.model.sidebar.multi.get().is_empty());
    // Context menu offers «Delete (N)» for a multi-selection.
    e.click_with("root", Modifiers::COMMAND);
    e.click_with("zeta", Modifiers::COMMAND);
    assert_eq!(e.model.sidebar.multi.get(), vec![rp("root.md"), rp("zeta.md")]);
    let menu = e.host().context_menu_at(e.center_of("zeta")).expect("context menu");
    let titles: Vec<String> = menu.itemArray().iter().map(|i| i.title().to_string()).collect();
    assert!(titles.iter().any(|t| t.ends_with("(2)")), "{titles:?}");
}

fn keyboard_navigation() {
    let e = env();
    e.click("Alpha"); // focuses the tree, expands Alpha, cursor = Alpha
    assert!(e.model.sidebar.focused.get());
    e.key(Key::DownArrow, Modifiers::NONE); // Sub
    assert_eq!(e.model.sidebar.cursor.get(), Some(rp("Alpha/Sub")));
    e.key(Key::Return, Modifiers::NONE); // expand Sub
    assert!(e.model.is_expanded(&rp("Alpha/Sub")));
    e.key(Key::DownArrow, Modifiers::NONE); // deep.md → opens
    assert_eq!(e.model.router.selected.get(), Some(rp("Alpha/Sub/deep.md")));
    e.key(Key::DownArrow, Modifiers::SHIFT); // ⇧↓ extends
    assert_eq!(e.model.sidebar.multi.get(), vec![rp("Alpha/Sub/deep.md"), rp("Alpha/one.md")]);
    e.key(Key::UpArrow, Modifiers::NONE);
    assert!(e.model.sidebar.multi.get().is_empty());
    // Delete on the cursor asks first.
    e.key(Key::Delete, Modifiers::NONE);
    let req = e.model.pending_delete.get().expect("delete asks");
    assert_eq!(req.paths, vec![rp("Alpha/Sub/deep.md")]);
    e.model.cancel_delete();
    assert!(e.model.pending_delete.get().is_none());
}

fn delete_flow_trashes_and_toasts() {
    let e = env();
    e.click("zeta");
    e.editor.take();
    e.model.delete_selected(); // ⌘⌫ with the tree focused → cursor
    e.model.confirm_delete();
    e.wait_for("zeta trashed", || e.model.tree.with(|t| t.find(&rp("zeta.md")).is_none()));
    assert!(e.trash.read_dir().unwrap().count() >= 1, "moved into the test trash");
    let log = e.editor.take();
    assert!(log.contains(&"flush".to_owned()) && log.contains(&"open:".to_owned()), "open note flushed + closed: {log:?}");
    assert!(e.model.router.selected.get().is_none());
    assert_eq!(e.model.toasts.current.get().map(|t| t.icon), Some("🗑".to_owned()));
    assert!(!Settings.search_recents().iter().any(|r| r.ends_with("zeta.md")));
}

fn create_and_inline_rename() {
    let e = env();
    // `.focused` moves the first responder only in the key window.
    e.win.set_key_for_test(true);
    e.model.create_note(Some(rp("Beta")));
    e.wait_for("new note", || e.model.sidebar.renaming.get().is_some());
    let created = e.model.sidebar.renaming.get().unwrap();
    assert!(created.as_str().starts_with("Beta/") && created.as_str().ends_with(".md"));
    assert!(e.model.is_expanded(&rp("Beta")));
    assert_eq!(e.model.router.selected.get(), Some(created.clone()));
    e.settle();
    let d = e.win.driver();
    assert_eq!(d.first_responder_class().as_deref().map(|c| c.contains("Text")), Some(true), "rename field focused");
    d.key_raw("a", "a", 0, Modifiers::COMMAND); // select all
    assert!(d.type_text("Renamed"));
    d.key(Key::Return, Modifiers::NONE);
    e.wait_for("renamed", || e.model.tree.with(|t| t.find(&rp("Beta/Renamed.md")).is_some()));
    assert_eq!(e.model.router.selected.get(), Some(rp("Beta/Renamed.md")));
    assert!(e.model.sidebar.renaming.get().is_none());
    // Double fire of the macOS Menu within 0.8 s is ignored (first wait out the note's guard window).
    e.win.pump(0.9);
    e.model.create_folder(None);
    e.model.create_folder(None);
    e.wait_for("folder", || e.model.sidebar.renaming.get().is_some());
    e.win.pump(0.3);
    let folders = fs::read_dir(e.model.vault_root.get().unwrap()).unwrap().filter(|x| x.as_ref().unwrap().path().is_dir()).count();
    assert_eq!(folders, 3, "one new folder only");
    // Esc cancels a rename.
    e.win.driver().key(Key::Escape, Modifiers::NONE);
    e.settle();
    assert!(e.model.sidebar.renaming.get().is_none());
}

fn hover_ask_opens_folder_chat() {
    let e = env();
    let before = e.host().button_frames().len();
    let p = e.center_of("Beta");
    e.win.driver().move_to(p);
    e.settle();
    let frames = e.host().button_frames();
    assert_eq!(frames.len(), before + 1, "✦ appears on hover");
    // The ✦ is the right-most button on Beta's row.
    let ask = frames.iter().filter(|r| (r.origin.y..r.origin.y + r.size.height).contains(&p.y)).max_by(|a, b| a.origin.x.total_cmp(&b.origin.x)).unwrap();
    e.win.driver().click(Point { x: ask.origin.x + ask.size.width / 2.0, y: p.y });
    e.settle();
    assert_eq!(e.model.router.view.get(), AppView::Chat);
    match e.model.router.chat_context.get() {
        ChatContext::Folder { name, file_count, path } => {
            assert_eq!((name.as_str(), file_count), ("Beta", 1));
            assert!(path.ends_with("/Beta"));
        }
        c => panic!("{c:?}"),
    }
    assert!(e.chat.log.borrow().iter().any(|l| l.starts_with("scope:folder:")));
    assert!(e.has_text("CHAT-PANEL"));
    // Highlight follows the chat context: Beta row selected while in chat.
    assert_eq!(e.model.highlighted(), Some(rp("Beta")));
    // Leaving the chat keeps it mounted (opacity 0) — streaming continues.
    e.model.go(AppView::Editor);
    e.settle();
    assert!(e.model.router.chat_opened.get());
}

fn context_menu_items() {
    let e = env();
    let titles = |t: &str| -> Vec<String> {
        e.host().context_menu_at(e.center_of(t)).unwrap().itemArray().iter().map(|i| i.title().to_string()).filter(|s| !s.is_empty()).collect()
    };
    let f = titles("Alpha");
    assert_eq!(f, ["New note", "New folder", "Rename", "Reveal in Finder", "Delete folder"]);
    let n = titles("root");
    assert_eq!(n, ["Rename", "Reveal in Finder", "Delete"]);
}

fn drag_source_payload() {
    let e = env();
    let from = e.center_of("root");
    e.win.driver().drag(from, Point { x: 700.0, y: 400.0 }, 8);
    e.settle();
    let report = e.win.driver().last_drag().expect("drag started");
    let item = report.payload.objects().first().and_then(|o| sage_app::ui::sidebar::parse_vault_item(o)).expect("vault item");
    assert_eq!(item.path, rp("root.md"));
    assert!(!item.is_folder);
    assert_eq!(report.payload.files()[0], e.model.vault_root.get().unwrap().join("root.md"));
    assert!(e.model.router.selected.get().is_none(), "a drag is not a click");
}

fn titlebar_theme_cycle_and_toast_lifetime() {
    let e = env();
    let before = Settings.theme_mode();
    let tb = e.host().button_frames().into_iter().filter(|r| r.origin.y < 44.0).max_by(|a, b| a.origin.x.total_cmp(&b.origin.x)).unwrap();
    e.win.driver().click(Point { x: tb.origin.x + tb.size.width / 2.0, y: tb.origin.y + tb.size.height / 2.0 });
    e.settle();
    assert_ne!(Settings.theme_mode(), before);
    let toast = e.model.toasts.current.get().expect("theme toast");
    assert_eq!(toast.icon, "🎨");
    assert!(e.has_text(&toast.text));
    // One at a time: a new toast replaces it; auto-dismiss after 2.8 s.
    e.model.toast_success("✓", "second");
    assert_eq!(e.model.toasts.current.get().unwrap().text, "second");
    e.win.pump(2.0);
    assert!(e.model.toasts.current.get().is_some());
    e.win.pump(1.2);
    assert!(e.model.toasts.current.get().is_none(), "dismissed after 2.8 s");
    // Sidebar toggle (⌘S path) hides the sidebar; titlebar gains the traffic-light spacer.
    e.model.toggle_sidebar();
    e.settle();
    assert!(!e.has_text("Alpha"));
    e.model.toggle_sidebar();
    e.settle();
    assert!(e.has_text("Alpha"));
}

/// Texts of the titlebar's breadcrumb (left of the right-side buttons, right of the sidebar), in order.
fn crumbs(e: &Env) -> Vec<String> {
    let left = if e.model.router.sidebar_open.get() { e.model.sidebar.width.get() } else { 0.0 };
    let mut t: Vec<(String, Rect)> = e.host().texts().into_iter().filter(|(_, r)| r.mid_y() < 44.0 && r.min_x() >= left).collect();
    t.sort_by(|a, b| a.1.min_x().total_cmp(&b.1.min_x()));
    t.into_iter().map(|(s, _)| s).collect()
}

/// 1.1.0 `crumbSegments` (RootView.swift:634) ignores the route: without a note the titlebar reads
/// «<vault> / Editor» in the editor, the chat, Settings and under the search palette (and «Sage /
/// Editor» without a vault); with a note it shows the note's path everywhere, copy-path included.
fn titlebar_crumbs_follow_the_note_not_the_route() {
    let e = env();
    let titlebar_buttons = |e: &Env| e.host().button_frames().into_iter().filter(|r| r.mid_y() < 44.0).count();
    let no_note = ["Vault", "/", "Editor"];
    assert_eq!(crumbs(&e), no_note, "editor, no note");
    e.model.open_chat(ChatContext::Vault);
    e.settle();
    assert_eq!(e.model.router.view.get(), AppView::Chat);
    assert_eq!(crumbs(&e), no_note, "chat, no note");
    let chat_buttons = titlebar_buttons(&e);
    titlebar_shots(&e);
    e.model.open_settings(sage_app::model::SettingsTab::Git);
    e.settle();
    assert_eq!(crumbs(&e), no_note, "Settings, no note");
    e.model.go(AppView::Editor);
    e.model.open_search();
    e.settle();
    assert_eq!(crumbs(&e), no_note, "search, no note");
    e.model.close_search();
    e.settle();

    e.click("root");
    let with_note = ["Vault", "/", "root"];
    assert_eq!(crumbs(&e), with_note, "editor, note");
    e.model.open_chat(ChatContext::Vault);
    e.settle();
    assert_eq!(crumbs(&e), with_note, "chat, note");
    assert_eq!(titlebar_buttons(&e), chat_buttons + 1, "copy-path button shown in the chat too");
    e.model.open_settings(sage_app::model::SettingsTab::General);
    e.settle();
    assert_eq!(crumbs(&e), with_note, "Settings, note");

    e.model.bind_vault(None);
    e.settle();
    assert_eq!(crumbs(&e), ["Sage", "/", "Editor"], "no vault");
}

/// Owner review captures of the chat route without a note (`SHELL_SHOTS=<dir>`): ru, dark + light.
fn titlebar_shots(e: &Env) {
    let Some(dir) = std::env::var_os("SHELL_SHOTS").map(PathBuf::from) else { return };
    use sage_core::localization::{AppLanguage, set_language};
    use sage_core::theme::AppTheme;
    fs::create_dir_all(&dir).unwrap();
    set_language(AppLanguage::Ru);
    for (name, mode) in [("titlebar-chat-ru-dark", AppTheme::Dark), ("titlebar-chat-ru-light", AppTheme::Light)] {
        while e.model.theme.get().mode != mode {
            e.model.cycle_theme(false);
        }
        e.settle();
        assert_eq!(crumbs(e), ["Vault", "/", "Редактор"], "ru chat");
        let img = kit_ui::testing::capture_presentation(e.host(), 2.0).expect("capture");
        img.write_png(&dir.join(format!("{name}.png"))).unwrap();
    }
    set_language(AppLanguage::En);
    e.settle();
}

fn ai_tasks_badges_and_toasts() {
    let e = env();
    let root = e.model.vault_root.get().unwrap();
    let file = root.join("root.md").to_string_lossy().into_owned();
    let ctx = ChatContext::File { name: "root.md".into(), path: file.clone() };
    let key = AITaskKey::chat(ctx.clone());
    e.model.on_task_event(sage_ai::TaskEvent::Started { key: key.clone(), label: "root.md".into(), route: AITaskRoute::OpenChat(ctx.clone()) });
    e.settle();
    assert_eq!(e.model.node_phase(&rp("root.md"), false), Some(AITaskPhase::Running));
    // Finished while the user is elsewhere → «Sage replied» + Open.
    e.model.on_task_event(sage_ai::TaskEvent::Finished(key.clone()));
    e.settle();
    let toast = e.model.toasts.current.get().expect("ai toast");
    assert_eq!(toast.subtitle.as_deref(), Some("root.md"));
    assert!(toast.action_label.is_some());
    e.model.toast_action();
    assert_eq!(e.model.router.view.get(), AppView::Chat);
    assert_eq!(e.model.router.chat_context.get(), ctx);
    assert_eq!(e.model.node_phase(&rp("root.md"), false), None, "seen → removed");
    // Finished while looking at it → marked read, no toast.
    e.model.toasts.dismiss();
    e.model.on_task_event(sage_ai::TaskEvent::Started { key: key.clone(), label: "root.md".into(), route: AITaskRoute::OpenChat(ctx.clone()) });
    e.model.on_task_event(sage_ai::TaskEvent::Finished(key.clone()));
    assert!(e.model.toasts.current.get().is_none());
    assert_eq!(e.model.node_phase(&rp("root.md"), false), None);
    // Vault chat badge on the nav row (running spinner) and cancellation.
    let vk = AITaskKey::chat(ChatContext::Vault);
    e.model.on_task_event(sage_ai::TaskEvent::Started { key: vk.clone(), label: "x".into(), route: AITaskRoute::OpenChat(ChatContext::Vault) });
    assert!(e.model.tasks.with(|r| r.is_running(&vk)));
    e.model.on_task_event(sage_ai::TaskEvent::Cancelled(vk.clone()));
    assert!(e.model.tasks.with(|r| r.phase(&vk).is_none()));
}

fn router_search_ask_and_shortcuts() {
    let e = env();
    // ⌘K opens the palette outside the chat, the chat-rail search inside it.
    e.click("root");
    e.win.driver().key('k', Modifiers::COMMAND);
    e.settle();
    assert!(e.model.router.search_open.get());
    e.model.close_search();
    e.model.ask_vault("  what is here  ");
    assert_eq!(e.model.router.view.get(), AppView::Chat);
    assert_eq!(e.chat.log.borrow().last().map(String::as_str), Some("ask:what is here"));
    e.win.driver().key('k', Modifiers::COMMAND);
    assert_eq!(e.chat.log.borrow().last().map(String::as_str), Some("rail-search"));
    e.model.invoke_inline_ai();
    assert_eq!(e.model.router.view.get(), AppView::Editor);
    assert_eq!(e.editor.take().last().map(String::as_str), Some("inline-ai"));
    e.model.open_settings(sage_app::model::SettingsTab::Git);
    assert_eq!(e.model.router.view.get(), AppView::Settings);
    assert_eq!(e.model.router.settings_tab.get(), sage_app::model::SettingsTab::Git);
    // Menu: localized, every shortcut item present, no ⌘N.
    let m = sage_app::menu::main_menu(&e.model, "Sage RS", Rc::new(|| {}));
    let all: Vec<String> = m.iter().flat_map(|top| top.submenu.clone().unwrap_or_default()).map(|i| i.title).collect();
    for k in [sage_core::localization::Key::MenuFind, sage_core::localization::Key::MenuAskSage, sage_core::localization::Key::MenuToggleSidebar] {
        assert!(all.iter().any(|t| t == sage_core::localization::t(k)), "{k:?}");
    }
    assert!(!m.iter().flat_map(|top| top.submenu.clone().unwrap_or_default()).any(|i| i.key.is_some_and(|(k, _)| k == KeyEquivalent::Char('n'))));
}

fn deep_link_semantics() {
    let e = env();
    let root = e.model.vault_root.get().unwrap();
    let file = root.join("Beta/three.md");
    let url = format!("sage-rs://open?path={}", file.to_string_lossy().replace(' ', "%20"));
    let link = sage_app::deeplink::parse(&url, sage_app::flavor::FLAVOR.url_scheme).unwrap();
    match sage_app::deeplink::resolve(&link, Some(&root)).unwrap() {
        sage_app::deeplink::Action::OpenInVault(f) => e.model.open_external(f, None),
        a => panic!("{a:?}"),
    }
    e.settle();
    assert_eq!(e.model.router.selected.get(), Some(rp("Beta/three.md")));
    assert!(e.model.is_expanded(&rp("Beta")), "ancestors expanded for the deep-linked note");
    // Outside the vault: the vault switches to `root`, then the note opens.
    let other = e._tmp.path().join("Other/2026-01-02");
    write(&other, "m.md", "x");
    let f = other.join("m.md");
    e.model.open_external(f.clone(), Some(e._tmp.path().join("Other")));
    e.wait_for("switched vault", || e.model.vault_root.get().is_some_and(|r| r.ends_with("Other")));
    e.wait_for("opened external", || e.model.router.selected.get() == Some(rp("2026-01-02/m.md")));
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("/usr/bin/git").args(args).current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn git_auto_sync_save_guard() {
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("remote.git");
    fs::create_dir_all(&remote).unwrap();
    git(&remote, &["init", "--bare", "-q", "-b", "main"]);
    let e = env_with(|d| {
        let v = small_vault(d);
        git(&v, &["init", "-q", "-b", "main"]);
        git(&v, &["config", "user.email", "test@sage.local"]);
        git(&v, &["config", "user.name", "Sage Test"]);
        git(&v, &["remote", "add", "origin", remote.to_str().unwrap()]);
        git(&v, &["add", "-A"]);
        git(&v, &["commit", "-q", "-m", "init"]);
        git(&v, &["push", "-q", "-u", "origin", "main"]);
        v
    });
    Settings.set_git_autosync(true);
    Settings.set_git_freq(sage_core::git::GitSyncFrequency::OnChange);
    e.model.refresh_git_binding();
    e.wait_for("git remote bound", || Settings.git_remote().is_some());
    e.editor.take();
    write(&e.model.vault_root.get().unwrap(), "root.md", "# root edited");
    e.model.on_local_edit();
    e.wait_for("sync ran", || e.editor.log.borrow().contains(&"git-ended".to_owned()));
    let log: Vec<String> = e.editor.take().into_iter().filter(|l| l == "flush" || l.starts_with("git-")).collect();
    assert_eq!(log, ["flush", "git-began", "git-ended"], "flush before commit, saves paused during sync");
    let remote_log = git(&remote, &["log", "--oneline", "main"]);
    assert_eq!(remote_log.lines().count(), 2, "auto-sync commit pushed: {remote_log}");
    // Cooldown: an edit right after a sync does not sync again within 5 s.
    e.model.on_local_edit();
    e.win.pump(3.0);
    assert!(!e.editor.log.borrow().contains(&"git-began".to_owned()));
    // Manual frequency: no automatic sync at all.
    Settings.set_git_freq(sage_core::git::GitSyncFrequency::Manual);
    assert!(!e.model.git_policy().may_auto_sync());
}

fn tray_panel() {
    let e = env();
    let m = e.model.clone();
    let acted: Rc<RefCell<Vec<sage_app::ui::tray::TrayAction>>> = Rc::default();
    let a2 = acted.clone();
    let host = Host::new(move || {
        let (m2, a3) = (m.clone(), a2.clone());
        sage_app::ui::tray::tray_view(
            &m,
            Rc::new(move |a| {
                a3.borrow_mut().push(a);
                if a != sage_app::ui::tray::TrayAction::Quit {
                    sage_app::ui::tray::perform(&m2, a);
                }
            }),
        )
    });
    let w = TestWindow::new(&host, Size { width: 280.0, height: 240.0 });
    host.render_now();
    let texts: Vec<String> = host.texts().into_iter().map(|(s, _)| s).collect();
    for t in ["Sage", "New chat", "Search", "Settings", "Quit Sage"] {
        assert!(texts.iter().any(|x| x == t), "{t} in {texts:?}");
    }
    assert!(w.click_text("Search"));
    w.pump(0.2);
    assert!(e.model.router.search_open.get());
    assert!(w.click_text("New chat"));
    assert_eq!(e.model.router.view.get(), AppView::Chat);
    assert_eq!(acted.borrow().len(), 2);
    // Before onboarding only Quit is offered.
    e.model.onboarded.set(false);
    host.render_now();
    let texts: Vec<String> = host.texts().into_iter().map(|(s, _)| s).collect();
    assert!(!texts.iter().any(|x| x == "New chat") && texts.iter().any(|x| x == "Quit Sage"));
    e.model.onboarded.set(true);
    // The production panel (StatusPanel, parked): opens in budget.
    let panel = kit_ui::appkit::StatusPanel::new(host.clone(), Size { width: 280.0, height: 200.0 }, || None);
    kit_ui::testing::park::park(&panel.ns_panel()).unwrap();
    let t0 = Instant::now();
    panel.open();
    let open_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert!(panel.is_open());
    panel.close();
    kit_ui::testing::park::unpark(&panel.ns_panel()).unwrap();
    println!("  tray panel open: {open_ms:.2} ms");
}

/// PLAN §11: renaming (then moving) a folder holding the open note keeps the note open at its new
/// path — no close in between — and the folder chat context, tree state and chat port follow it.
fn folder_rename_keeps_open_note() {
    let e = env();
    let root = e.model.vault_root.get().unwrap();
    e.click("Alpha");
    e.click("one");
    assert_eq!(e.model.router.selected.get(), Some(rp("Alpha/one.md")));
    e.model.ask_about(&rp("Alpha"));
    assert_eq!(e.model.router.view.get(), AppView::Chat);
    e.model.go(AppView::Editor);
    e.editor.take();
    e.chat.log.borrow_mut().clear();
    let closed = std::cell::Cell::new(false);
    e.model.rename(&rp("Alpha"), "Renamed");
    e.wait_for("rename landed", || {
        closed.set(closed.get() || e.model.router.selected.with(Option::is_none));
        !e.model.has_moves_in_flight() && e.model.tree.with(|t| t.find(&rp("Renamed/one.md")).is_some())
    });
    assert!(!closed.get(), "the open note never closed");
    assert_eq!(e.model.router.selected.get(), Some(rp("Renamed/one.md")));
    let log = e.editor.take();
    assert!(log.contains(&"open:Renamed/one.md".to_owned()), "{log:?}");
    assert!(!log.iter().any(|l| l == "open:"), "editor never emptied: {log:?}");
    assert!(e.model.is_expanded(&rp("Renamed")) && !e.model.is_expanded(&rp("Alpha")));
    assert_eq!(e.model.sidebar.cursor.get(), Some(rp("Renamed/one.md")));
    let want = root.join("Renamed").to_string_lossy().into_owned();
    match e.model.router.chat_context.get() {
        ChatContext::Folder { name, path, .. } => assert_eq!((name.as_str(), path), ("Renamed", want)),
        other => panic!("folder chat context lost: {other:?}"),
    }
    assert!(e.chat.log.borrow().contains(&"moved:Alpha>Renamed".to_owned()));
    assert!(e.has_text("Renamed") && !e.has_text("Alpha"));

    // Moving the note itself into another folder: same guarantees.
    e.model.move_item(&rp("Renamed/one.md"), &rp("Beta"));
    e.wait_for("move landed", || {
        closed.set(closed.get() || e.model.router.selected.with(Option::is_none));
        !e.model.has_moves_in_flight() && e.model.tree.with(|t| t.find(&rp("Beta/one.md")).is_some())
    });
    assert!(!closed.get(), "the open note never closed on move");
    assert_eq!(e.model.router.selected.get(), Some(rp("Beta/one.md")));
    assert!(root.join("Beta/one.md").is_file() && !root.join("Renamed/one.md").exists());
    // The folder context does not contain the note any more: it stays on the folder.
    assert!(matches!(e.model.router.chat_context.get(), ChatContext::Folder { name, .. } if name == "Renamed"));
}

/// Editor hooks the shell owns: quit pulls the JS tail (`flush_all`) before AppKit continues to
/// `will_terminate` (flush + pending update); a UI-language change re-sends the in-web strings; the
/// AI ▸ «Ask in chat» ⌘L menu item routes to the editor's `ask_in_chat`.
fn editor_hooks_quit_language_ask_in_chat() {
    let e = env();
    e.click("zeta");
    e.editor.take();
    let order: Rc<RefCell<Vec<String>>> = Rc::default();
    let (o, ed) = (order.clone(), e.editor.clone());
    assert!(e.model.prepare_quit(Box::new(move || {
        o.borrow_mut().extend(ed.take());
        o.borrow_mut().push("terminate".into());
    })));
    assert_eq!(*order.borrow(), vec!["flush-all".to_owned(), "terminate".to_owned()], "flush before terminating");

    Settings.set_language(sage_core::localization::AppLanguage::Ru);
    e.wait_for("strings re-sent (ru)", || e.editor.log.borrow().iter().any(|l| l == "refresh-strings"));
    e.editor.take();
    Settings.set_language(sage_core::localization::AppLanguage::En);
    e.wait_for("strings re-sent (en)", || e.editor.log.borrow().iter().any(|l| l == "refresh-strings"));
    e.editor.take();

    fn find(items: &[MenuItem], c: char) -> Option<MenuItem> {
        items.iter().find_map(|it| match (&it.key, &it.submenu) {
            (Some((KeyEquivalent::Char(k), m)), _) if *k == c && *m == Modifiers::COMMAND => Some(it.clone()),
            (_, Some(sub)) => find(sub, c),
            _ => None,
        })
    }
    let menu = sage_app::menu::main_menu(&e.model, "Sage", Rc::new(|| {}));
    let ask = find(&menu, 'l').expect("⌘L menu item");
    (ask.action.expect("⌘L action"))();
    assert_eq!(e.editor.take(), vec!["ask-in-chat".to_owned()]);

    // The editor is told when Chat / Settings cover it (its CA loops stop while hidden).
    e.model.go(AppView::Chat);
    assert_eq!(e.editor.visible.get(), Some(false), "hidden under the chat");
    e.model.go(AppView::Editor);
    assert_eq!(e.editor.visible.get(), Some(true), "visible again");
    e.model.open_settings(sage_app::model::SettingsTab::General);
    assert_eq!(e.editor.visible.get(), Some(false), "hidden under Settings");
    e.model.go(AppView::Editor);
    assert_eq!(e.editor.visible.get(), Some(true));
}

/// Migration M6 meets an unreadable 1.x `chats.json`: the file is kept byte for byte and the user sees
/// one toast on the next activation — once (persisted flag), not on later activations or launches.
fn chats_import_failure_toast_once() {
    use sage_app::migrations::{CHATS_DIR, CHATS_V1, Context, M6Outcome, m6_import_chats};
    use sage_core::localization::{Key, t};
    let e = env();
    let support = tempfile::tempdir().unwrap();
    let v1 = support.path().join(CHATS_V1);
    fs::write(&v1, b"{not json").unwrap();
    let store = sage_ai::SessionStore::open(&support.path().join(CHATS_DIR));
    let mut download = |_: &'static str| {};
    let read_secret = |_: &str| false;
    let ctx = Context {
        settings: sage_core::settings::SettingsOn::new(kit_platform::prefs::standard()),
        app_support: support.path().to_path_buf(),
        current_version: "2.0.0".into(),
        bundle_path: String::new(),
        sessions: &store,
        start_speech_download: &mut download,
        read_secret: &read_secret,
        login_item: None,
    };
    assert!(matches!(m6_import_chats(&ctx), M6Outcome::Undecodable(_)));
    assert_eq!(fs::read(&v1).unwrap(), b"{not json", "chats.json kept");
    assert!(Settings.chats_import_notice(), "toast pending");

    e.model.toasts.dismiss();
    e.model.did_become_active();
    e.settle();
    let toast = e.model.toasts.current.get().expect("import toast");
    assert_eq!(toast.text, t(Key::ToastChatsImportFailed));
    assert!(e.has_text(&toast.text), "toast on screen");
    assert!(!Settings.chats_import_notice(), "shown → flag cleared");

    e.model.toasts.dismiss();
    e.model.did_become_active();
    e.settle();
    assert!(e.model.toasts.current.get().is_none(), "shown once");
    assert!(matches!(m6_import_chats(&ctx), M6Outcome::AlreadyImported), "next launch: nothing to import");
    assert!(!Settings.chats_import_notice());
    assert_eq!(fs::read(&v1).unwrap(), b"{not json", "never overwritten");
}

unsafe extern "C" {
    /// `<time.h>`: nanoseconds of `clock_id`.
    fn clock_gettime_nsec_np(clock_id: u32) -> u64;
}

/// `CLOCK_THREAD_CPUTIME_ID` (macOS `<time.h>`).
const CLOCK_THREAD_CPUTIME_ID: u32 = 16;

/// CPU ms of the calling thread so far — immune to preemption when other processes load the machine
/// (wall-clock render stats inflate with the load average).
fn thread_cpu_ms() -> f64 {
    // SAFETY: plain libc call with a valid clock id.
    unsafe { clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) as f64 / 1e6 }
}

/// One measured operation: main-thread CPU ms of the whole operation (model change + every render it
/// triggers) and the wall ms + phase breakdown of its slowest host render.
#[derive(Clone, Copy, Default)]
struct Worst {
    cpu: f64,
    /// Host renders the operation triggered.
    renders: usize,
    wall: f64,
    stats: Option<kit_ui::host::RenderStats>,
}

impl Worst {
    fn add(&mut self, w: Worst) {
        if w.cpu > self.cpu {
            *self = w;
        }
    }
}

impl std::fmt::Display for Worst {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        write!(f, "cpu {:.2} ms, {} render(s), slowest wall {:.2} ms", self.cpu, self.renders, self.wall)?;
        if let Some(s) = self.stats {
            write!(
                f,
                " (build {:.2} layout {:.2} reconcile {:.2} commit {:.2} finish {:.2})",
                ms(s.build),
                ms(s.layout),
                ms(s.reconcile),
                ms(s.commit),
                ms(s.finish)
            )?;
        }
        Ok(())
    }
}

/// Main-thread cost of `f` plus the coalesced flush it triggers (`kit_ui::render_now` renders dirty
/// hosts only, like the run-loop flush of a real frame): thread CPU of the whole operation, and kit-ui
/// `RenderStats` (build + layout + reconcile + commit) of its slowest render.
fn measure(f: impl FnOnce()) -> Worst {
    take_render_stats();
    let c0 = thread_cpu_ms();
    f();
    kit_ui::render_now();
    let cpu = thread_cpu_ms() - c0;
    let stats = take_render_stats();
    let mut w = Worst { cpu, renders: stats.len(), ..Worst::default() };
    for s in stats {
        let wall = s.total.as_secs_f64() * 1000.0;
        if wall > w.wall {
            w.wall = wall;
            w.stats = Some(s);
        }
    }
    w
}

/// `q`-quantile of `xs` (ms).
fn quantile(xs: &[f64], q: f64) -> f64 {
    let mut xs = xs.to_vec();
    xs.sort_by(f64::total_cmp);
    xs.get(((xs.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or(0.0)
}

/// The scroll view with the tallest document under `v` (the sidebar tree of a big vault).
fn tallest_scroll_view(v: &objc2_app_kit::NSView) -> Option<objc2::rc::Retained<objc2_app_kit::NSScrollView>> {
    let height = |s: &objc2_app_kit::NSScrollView| s.documentView().map(|d| d.frame().size.height).unwrap_or(0.0);
    let mut best = v.downcast_ref::<objc2_app_kit::NSScrollView>().map(objc2::Message::retain);
    for c in v.subviews().iter() {
        if let Some(s) = tallest_scroll_view(&c)
            && best.as_ref().is_none_or(|b| height(&s) > height(b))
        {
            best = Some(s);
        }
    }
    best
}

/// One trackpad frame of the tree: the window's hit test for the wheel event, then the clip view moves
/// by `dy` (what `scrollWheel:` does; kit-ui's bounds observer culls/queues lazy rows).
fn scroll_frame(e: &Env, sv: &objc2_app_kit::NSScrollView, at: Point, dy: f64) {
    let _ = e.win.driver().hit_class_at(at);
    let clip = sv.contentView();
    let mut o = clip.bounds().origin;
    let max = sv.documentView().map(|d| d.frame().size.height).unwrap_or(0.0) - clip.bounds().size.height;
    o.y = (o.y + dy).clamp(0.0, max.max(0.0));
    clip.scrollToPoint(o);
    sv.reflectScrolledClipView(&clip);
}

fn perf_sidebar_1500_notes_160_folders() {
    let e = env_with(|d| big_vault(d, "Big", 160, 1500));
    assert_eq!(e.model.tree.with(|t| t.node(t.root).recursive_notes), 1500);
    record_render_stats(true);
    // Warm; nothing dirty is left for the first measured operation.
    kit_ui::render_now();
    // Expand every top folder and every subfolder (all 1500 notes + 160 folders in the flat list).
    let mut worst_expand = Worst::default();
    let snap = e.model.tree.get();
    let folders: Vec<RelPath> = snap.nodes().filter(|(_, n)| n.is_folder() && !n.path.is_root()).map(|(_, n)| n.path.clone()).collect();
    for f in &folders {
        worst_expand.add(measure(|| e.model.toggle_folder(f)));
    }
    let rows = e.model.flat().len();
    assert_eq!(rows, 1500 + folders.len());
    // Full flatten of the list (cache dropped by a sort change; the prefs write is outside the timing).
    e.model.set_sort(sage_core::sidebar_prefs::SidebarSort::Modified);
    let t0 = thread_cpu_ms();
    let _ = e.model.flat();
    let flatten_ms = thread_cpu_ms() - t0;
    e.model.set_sort(sage_core::sidebar_prefs::SidebarSort::Name);
    kit_ui::render_now();
    // Real wheel events scroll the tree (responder chain → NSScrollView → lazy rows).
    let tree_point = Point { x: 120.0, y: 400.0 };
    assert!(e.win.driver().scroll(tree_point, 0.0, 400.0), "tree scrolls");
    e.win.driver().scroll(tree_point, 0.0, -400.0);
    kit_ui::render_now();
    // Scroll frames of a fast trackpad flick: 24 pt per display frame (≈ 2900 pt/s at 120 Hz) = the
    // wheel event's hit test + clip move + the coalesced render; rows materialise near the viewport only.
    // (Synthesized wheel events are not timed: creating them costs a WindowServer round trip.)
    let sv = tallest_scroll_view(&e.win.driver().window().contentView().expect("content view")).expect("tree scroll view");
    let mut worst_scroll = Worst::default();
    let mut scrolls = Vec::new();
    let mut relayouts = 0;
    for i in 0..300 {
        let dy = if (i / 250) % 2 == 0 { 24.0 } else { -24.0 };
        let w = measure(|| scroll_frame(&e, &sv, tree_point, dy));
        scrolls.push(w.cpu);
        relayouts += usize::from(w.renders > 0);
        worst_scroll.add(w);
    }
    // Route switches.
    let mut worst_route = Worst::default();
    for v in [AppView::Settings, AppView::Chat, AppView::Editor, AppView::Chat, AppView::Editor] {
        worst_route.add(measure(|| e.model.go(v)));
    }
    // Hover a row (✦ pops in).
    let mut worst_hover = Worst::default();
    for y in [300.0, 340.0, 380.0, 420.0, 460.0] {
        worst_hover.add(measure(|| e.win.driver().move_to(Point { x: 120.0, y })));
    }
    // Idle: nothing changed → no render.
    e.win.pump(0.3);
    take_render_stats();
    e.win.pump(0.5);
    let idle_renders = take_render_stats().len();
    record_render_stats(false);
    println!(
        "  1500 notes/160 folders ({rows} rows):\n    worst expand {worst_expand}\n    flatten cpu {flatten_ms:.2} ms\n    scroll frame cpu median {:.2} ms, p95 {:.2} ms ({relayouts}/{} frames re-laid out), worst {worst_scroll}\n    worst route switch {worst_route}\n    worst hover {worst_hover}\n    idle renders in 0.5 s: {idle_renders}",
        quantile(&scrolls, 0.5),
        quantile(&scrolls, 0.95),
        scrolls.len()
    );
    assert_eq!(idle_renders, 0, "idle renders");
    let mut report = sage_bench::Report::new("shell");
    report.metric("route_switch_main_ms_max", worst_route.cpu, "ms", Some(8.0));
    report.metric("tree_1500_expand_main_ms_max", worst_expand.cpu, "ms", Some(8.0));
    report.metric("tree_1500_flatten_main_ms", flatten_ms, "ms", Some(5.0));
    report.metric("tree_1500_scroll_main_ms_max", worst_scroll.cpu, "ms", Some(2.0));
    report.metric("tree_1500_idle_renders_half_second", idle_renders as f64, "renders", Some(0.0));
    // Budgets are release numbers (`cargo test --release`); a debug build only reports.
    if !cfg!(debug_assertions) {
        assert!(worst_route.cpu < 8.0, "route switch {worst_route} ≥ 8 ms");
        assert!(worst_expand.cpu < 8.0, "expand {worst_expand} ≥ 8 ms");
        assert!(worst_scroll.cpu <= 2.0, "scroll frame {worst_scroll} > 2 ms");
        assert!(flatten_ms <= 5.0, "flatten {flatten_ms:.2} ms > 5 ms");
    }
}

fn perf_tree_expand_10k() {
    let e = env_with(|d| big_vault(d, "Huge", 500, 10_000));
    record_render_stats(true);
    kit_ui::render_now();
    let snap = e.model.tree.get();
    let tops: Vec<RelPath> = snap.children(snap.root).iter().map(|id| snap.node(*id).path.clone()).collect();
    for t in &tops {
        e.model.expand(t);
    }
    // Flushed: the first measured toggle must not carry the plain render of the expansions above.
    kit_ui::render_now();
    let subs: Vec<RelPath> = snap.nodes().filter(|(_, n)| n.is_folder() && n.depth == 1).map(|(_, n)| n.path.clone()).collect();
    let mut worst = Worst::default();
    for s in subs.iter().take(40) {
        worst.add(measure(|| e.model.toggle_folder(s)));
    }
    record_render_stats(false);
    println!("  10k nodes: {} nodes, worst expand {worst}, {} rows", snap.len(), e.model.flat().len());
    sage_bench::Report::new("tree 10k").metric("tree_10000_expand_main_ms_max", worst.cpu, "ms", Some(8.0));
    if !cfg!(debug_assertions) {
        assert!(worst.cpu < 8.0, "expand on 10k nodes {worst} ≥ 8 ms");
    }
}

fn main() {
    // SAFETY: single-threaded at this point (before any service thread starts).
    unsafe { std::env::set_var("SAGE_DEFAULTS_SUITE", SUITE) };
    kit_platform::identity::install(sage_app::flavor::IDENTITY);
    let _ = sage_design::typography::SageFonts::register();
    kit_ui::testing::park::install();
    sage_bench::use_interactive_qos();
    let filter = std::env::args().nth(1).filter(|a| !a.starts_with('-'));
    let tests: Vec<(&str, fn())> = vec![
        ("tree_shows_top_level_and_expands", tree_shows_top_level_and_expands),
        ("click_opens_note_and_titlebar_crumbs", click_opens_note_and_titlebar_crumbs),
        ("multi_select_cmd_and_shift", multi_select_cmd_and_shift),
        ("keyboard_navigation", keyboard_navigation),
        ("delete_flow_trashes_and_toasts", delete_flow_trashes_and_toasts),
        ("create_and_inline_rename", create_and_inline_rename),
        ("hover_ask_opens_folder_chat", hover_ask_opens_folder_chat),
        ("context_menu_items", context_menu_items),
        ("drag_source_payload", drag_source_payload),
        ("titlebar_theme_cycle_and_toast_lifetime", titlebar_theme_cycle_and_toast_lifetime),
        ("titlebar_crumbs_follow_the_note_not_the_route", titlebar_crumbs_follow_the_note_not_the_route),
        ("ai_tasks_badges_and_toasts", ai_tasks_badges_and_toasts),
        ("router_search_ask_and_shortcuts", router_search_ask_and_shortcuts),
        ("deep_link_semantics", deep_link_semantics),
        ("git_auto_sync_save_guard", git_auto_sync_save_guard),
        ("tray_panel", tray_panel),
        ("perf_sidebar_1500_notes_160_folders", perf_sidebar_1500_notes_160_folders),
        ("perf_tree_expand_10k", perf_tree_expand_10k),
        ("folder_rename_keeps_open_note", folder_rename_keeps_open_note),
        ("editor_hooks_quit_language_ask_in_chat", editor_hooks_quit_language_ask_in_chat),
        ("chats_import_failure_toast_once", chats_import_failure_toast_once),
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
    // Scratch suite cleanup.
    let _ = Command::new("/usr/bin/defaults").args(["delete", SUITE]).output();
    if let Some(home) = std::env::var_os("HOME") {
        let _ = fs::remove_file(Path::new(&home).join("Library/Preferences").join(format!("{SUITE}.plist")));
    }
    if !failed.is_empty() {
        eprintln!("failed: {failed:?}");
        std::process::exit(1);
    }
}

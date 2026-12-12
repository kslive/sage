//! App lifecycle (`SageApp.swift` + `AppDelegate`): launch sequence, the single main window, the main menu,
//! the menu-bar extra, deep links, and the quit path (editor flush → OTA hand-off).
//!
//! Launch order (before any UI reads state): fresh-install guard (`sage.build`) → fonts → secrets store →
//! on one worker: speech service, migrations M1–M9 on a short-lived chat store, then the services (agent
//! opens the store after the migrations released it) → main: `AppModel`, screens, vault bind → window,
//! menu, tray. The first frame is drawn by `render_now` before the window is ordered in.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use kit_ui::appkit::app::{self as nsapp, ActivationPolicy, AppCallbacks, TerminateReply, scheme_of};
use kit_ui::appkit::{MainWindow, OpenPanelOptions, WindowConfig, open_panel};
use kit_ui::prelude::*;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSAlert, NSAlertStyle, NSAppearance, NSApplication, NSColor, NSModalResponse, NSWindowStyleMask};
use objc2_foundation::{NSSize, NSString};
use sage_core::localization::{Key, t};
use sage_core::settings::{Settings, SettingsOn};
use sage_design::tokens::ThemePalette;
use sage_design::typography::SageFonts;

use crate::flavor::FLAVOR;
use crate::migrations;
use crate::model::{AppModel, DeleteRequest, ModelOptions};
use crate::services::{ServicePaths, Services};
use crate::ui::tray::Tray;

/// `DesignSystem.windowSize` (1180×760) and the RootView minimum (920×620).
pub const WINDOW_SIZE: (f64, f64) = (1180.0, 760.0);
pub const WINDOW_MIN: (f64, f64) = (920.0, 620.0);

/// Everything the launch produced (kept alive for the process lifetime).
pub struct App {
    pub model: Rc<AppModel>,
    pub window: Rc<MainWindow>,
    pub host: Host,
    pub tray: Option<Tray>,
    pub migrations: Option<migrations::Report>,
    /// Concrete screen handles (editor host, chat panel) — QA drives them directly.
    pub wired: RefCell<crate::wiring::Wired>,
    /// Process main → first root render, split into disjoint intervals for
    /// live QA. It excludes the separate asynchronous editor-ready wait.
    pub(crate) first_frame: [Duration; 5],
    /// Invisible QA builds the real alert and uses its normal handler without
    /// ordering an AppKit sheet onto the user's display.
    qa_delete: RefCell<Option<DeleteAlert>>,
    launch_pending: Cell<bool>,
    _autoquit: Option<Timer>,
}

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
}

/// The running app (main thread).
pub fn app() -> Option<Rc<App>> {
    APP.with(|a| a.borrow().clone())
}

fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("main thread")
}

/// Live-QA / dev test-hook run: invisible (no Dock icon, no status item, no frame autosave).
fn qa_run() -> bool {
    kit_qa::hooks::test_hook_active() || std::env::var_os("SAGE_QA").is_some()
}

/// `FreshInstallGuard.resetIfNewBuild`: records the running `CFBundleVersion` (non-destructive).
fn fresh_install_guard() {
    if let Some(build) = kit_platform::workspace::main_bundle_info_string("CFBundleVersion")
        && Settings.build().as_deref() != Some(build.as_str())
    {
        Settings.set_build(&build);
    }
}

/// Migrations + services on one worker (blocking I/O never on main); main waits for it.
fn launch_services() -> (Services, Option<migrations::Report>) {
    std::thread::Builder::new()
        .name("sage-launch".into())
        .spawn(|| {
            let paths = ServicePaths::system();
            let id = kit_platform::identity::get();
            let speech = sage_speech::SpeechService::new(sage_speech::asr_config(&paths.app_support, id.is_dev));
            let report = {
                let store = sage_ai::SessionStore::open(&paths.app_support.join(migrations::CHATS_DIR));
                let sp = speech.clone();
                let mut download = move |model: &'static str| sp.download(model);
                let read_secret = |a: &str| sage_core::secrets::get(a).is_some();
                let login = |on: bool| kit_platform::login_item::set_enabled(on);
                let allow_login = FLAVOR.register_login_item && !qa_run();
                let bundle_path = kit_platform::workspace::main_bundle_path()
                    .and_then(|p| std::fs::canonicalize(p).ok())
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut ctx = migrations::Context {
                    settings: SettingsOn::new(kit_platform::prefs::standard()),
                    app_support: paths.app_support.clone(),
                    current_version: kit_platform::workspace::main_bundle_info_string("CFBundleShortVersionString")
                        .unwrap_or_else(|| sage_core::APP_VERSION.to_owned()),
                    bundle_path,
                    sessions: &store,
                    start_speech_download: &mut download,
                    read_secret: &read_secret,
                    login_item: allow_login.then_some(&login as &dyn Fn(bool) -> bool),
                };
                migrations::run_all(&mut ctx)
            };
            (Services::system(&paths, speech), Some(report))
        })
        .expect("spawn launch")
        .join()
        .unwrap_or_else(|_| (Services::default(), None))
}

/// `NSColor(name:dynamicProvider:)` of the theme background (live-resize gaps never show AppKit's grey).
fn window_background(accent: sage_core::theme::AccentPreset) -> Retained<NSColor> {
    let (light, dark) = (ThemePalette::light(accent).bg, ThemePalette::dark(accent).bg);
    let (light, dark) = (light.ns(ColorScheme::Light), dark.ns(ColorScheme::Dark));
    let provider = block2::RcBlock::new(move |a: std::ptr::NonNull<NSAppearance>| {
        // SAFETY: AppKit passes a valid appearance; both colours live as long as the block.
        let c = match scheme_of(unsafe { a.as_ref() }) {
            ColorScheme::Light => &light,
            ColorScheme::Dark => &dark,
        };
        std::ptr::NonNull::from(&**c)
    });
    // SAFETY: the provider returns a valid, block-owned NSColor for every appearance.
    unsafe { NSColor::colorWithName_dynamicProvider(None, &provider) }
}

struct DeleteAlert {
    request: DeleteRequest,
    alert: Retained<NSAlert>,
    handler: block2::RcBlock<dyn Fn(NSModalResponse)>,
}

impl App {
    pub(crate) fn check_qa_delete(&self) -> Result<(), String> {
        let current = self.qa_delete.borrow();
        let prompt = current.as_ref().ok_or("no isolated delete alert")?;
        if self.model.pending_delete.get().as_ref() != Some(&prompt.request) {
            return Err("delete alert does not match the outstanding request".into());
        }
        let buttons = prompt.alert.buttons();
        if buttons.len() != 2 || !buttons.objectAtIndex(0).hasDestructiveAction()
            || buttons.objectAtIndex(1).hasDestructiveAction()
            || buttons.objectAtIndex(1).title().to_string() != t(Key::CommonCancel)
        {
            return Err("invalid confirm/cancel controls on the delete alert".into());
        }
        Ok(())
    }

    pub(crate) fn answer_qa_delete(&self, confirm: bool) -> Result<(), String> {
        self.check_qa_delete()?;
        let prompt = self.qa_delete.borrow_mut().take().ok_or("missing delete alert")?;
        prompt.handler.call((if confirm { 1000 } else { 1001 },));
        Ok(())
    }
}

/// `.alert(…)` for a pending delete, as a sheet on the main window (destructive default button).
fn present_delete_alert(model: &Rc<AppModel>, window: &MainWindow, req: &DeleteRequest) {
    let mtm = mtm();
    let alert = NSAlert::new(mtm);
    let title = if req.folder { t(Key::AppDeleteFolder) } else { t(Key::CommonDelete) };
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(&format!("«{}»", req.name)));
    alert.setAlertStyle(NSAlertStyle::Warning);
    let ok = alert.addButtonWithTitle(&NSString::from_str(title));
    ok.setHasDestructiveAction(true);
    alert.addButtonWithTitle(&NSString::from_str(t(Key::CommonCancel)));
    let m = Rc::downgrade(model);
    let request = req.clone();
    let handler = block2::RcBlock::new(move |r: NSModalResponse| {
        if let Some(m) = m.upgrade() && m.pending_delete.get().as_ref() == Some(&request) {
            // NSAlertFirstButtonReturn = 1000.
            if r == 1000 { m.confirm_delete() } else { m.cancel_delete() }
        }
    });
    if qa_run() {
        // A hidden parent is not sufficient. AppKit may put its NSAlert
        // on the active screen independently of the parent window's state.
        if let Some(app) = app() {
            app.qa_delete.replace(Some(DeleteAlert { request: req.clone(), alert, handler }));
        }
    } else {
        alert.beginSheetModalForWindow_completionHandler(window.ns_window(), Some(&handler));
    }
}

fn show_main() {
    if let Some(a) = app() {
        if qa_run() && kit_qa::verbs::intercept_activate() {
            return;
        }
        a.launch_pending.set(false);
        a.window.show(true);
    }
}

/// Parses + validates deep links off main, then routes them on main.
fn open_urls(urls: Vec<String>) {
    let Some(a) = app() else { return };
    let id = a.model.id();
    let root = a.model.vault_root.get();
    for url in urls {
        let Some(link) = crate::deeplink::parse(&url, FLAVOR.url_scheme) else { continue };
        let root = root.clone();
        std::thread::spawn(move || {
            let Some(action) = crate::deeplink::resolve(&link, root.as_deref()) else { return };
            id.hop(move |m| match action {
                crate::deeplink::Action::OpenInVault(file) => m.open_external(file, None),
                crate::deeplink::Action::SwitchVault { file, root } => m.open_external(file, Some(root)),
            });
        });
    }
}

/// `@main`: runs the app (never returns).
pub fn run(start: Instant) -> ! {
    let _ = mtm();
    fresh_install_guard();
    #[cfg(feature = "prod")]
    let fonts = kit_ui::font::bundle_resources_dir()
        .ok_or_else(|| "missing app resources".to_owned())
        .and_then(|dir| SageFonts::register_from(&dir.join("fonts")));
    #[cfg(not(feature = "prod"))]
    let fonts = SageFonts::register();
    if let Err(e) = fonts {
        kit_platform::log::Logger::new("lifecycle").error(&format!("fonts: {e}"));
    }
    sage_core::secrets::install_with_legacy_keychain(!qa_run());
    let callbacks = AppCallbacks {
        // Quit: the editor pulls the JS debounce tail and writes it (≤ 1 s guard), then AppKit continues.
        should_terminate: Some(Box::new(|| match app() {
            Some(a) if a.model.prepare_quit(Box::new(|| nsapp::reply_to_terminate(true))) => TerminateReply::Later,
            _ => TerminateReply::Now,
        })),
        // `applicationWillTerminate`: `.sageFlushAll`, then `UpdateService.applyPendingOnQuit()`.
        will_terminate: Some(Box::new(|| {
            if let Some(a) = app() {
                a.model.flush_all();
            }
            crate::updater::apply_pending_on_quit();
        })),
        should_handle_reopen: Some(Box::new(|has_visible| {
            if !has_visible {
                show_main();
            }
            true
        })),
        did_become_active: Some(Box::new(|| {
            if let Some(a) = app() {
                if a.launch_pending.get() && !qa_run() {
                    a.launch_pending.set(false);
                    a.window.ns_window().orderFront(None);
                }
                a.model.did_become_active();
            }
        })),
        did_resign_active: None,
        open_urls: Some(Box::new(open_urls)),
    };
    nsapp::run(move || did_finish_launching(start), callbacks)
}

fn did_finish_launching(start: Instant) {
    let invisible = qa_run();
    nsapp::set_activation_policy(if invisible { ActivationPolicy::Accessory } else { ActivationPolicy::Regular });
    let platform = Instant::now();
    let (services, report) = launch_services();
    let services_ready = Instant::now();
    let mut options = ModelOptions::system();
    options.git_forced_off |= invisible;
    let model = AppModel::new(services, options);
    let wired = crate::wiring::install_screens(&model, report.as_ref());
    // Preview the same tour as Settings → Updates in a local build. Leave
    // first-run setup, a pending upgrade and the persisted version alone.
    if crate::flavor::IDENTITY.is_dev
        && model.onboarded.get()
        && model.whats_new.with(Option::is_none)
        && std::env::args_os().skip(1).any(|arg| arg == "--whats-new")
    {
        model.replaying_showcase.set(true);
    }
    let wired_at = Instant::now();

    // The single main window (no ⌘N second window).
    let window_cell: Rc<RefCell<Option<Rc<MainWindow>>>> = Rc::default();
    let applied: Rc<Cell<Option<Option<ColorScheme>>>> = Rc::new(Cell::new(None));
    let host = {
        let (m, wc, applied) = (model.clone(), window_cell.clone(), applied.clone());
        Host::new(move || {
            m.set_system_dark(nsapp::system_color_scheme() == ColorScheme::Dark);
            let scheme = sage_design::tokens::SageTheme::preferred_color_scheme(&m.theme.get());
            if applied.get() != Some(scheme)
                && let Some(w) = &*wc.borrow()
            {
                w.set_appearance(scheme);
                applied.set(Some(scheme));
            }
            crate::ui::shell::root_view(&m)
        })
    };
    let mut cfg = WindowConfig::main_hidden_titlebar(
        kit_platform::identity::get().app_name,
        NSSize::new(WINDOW_SIZE.0, WINDOW_SIZE.1),
        NSSize::new(WINDOW_MIN.0, WINDOW_MIN.1),
    );
    cfg.background = Some(window_background(model.theme.get().accent));
    let identity = crate::flavor::IDENTITY;
    let preview = identity.is_dev && std::env::var_os(identity.defaults_suite_env).is_some_and(|s| !s.is_empty());
    if invisible || preview {
        // Frame autosave uses the app domain even when a visible first-run
        // preview uses a separate defaults suite and home directory.
        cfg.autosave_name = None;
    }
    let window = Rc::new(MainWindow::new(&cfg, &host.ns_view()));
    let scheme = sage_design::tokens::SageTheme::preferred_color_scheme(&model.theme.get());
    window.set_appearance(scheme);
    applied.set(Some(scheme));
    *window_cell.borrow_mut() = Some(window.clone());
    {
        let (m, w) = (Rc::downgrade(&model), Rc::downgrade(&window));
        window.on_resize(move |_| {
            if let (Some(m), Some(w)) = (m.upgrade(), w.upgrade()) {
                m.fullscreen.set_if_changed(w.ns_window().styleMask().contains(NSWindowStyleMask::FullScreen));
            }
        });
    }

    // Native hooks the model drives.
    {
        let mut h = model.hooks.borrow_mut();
        let (m, w) = (Rc::downgrade(&model), Rc::downgrade(&window));
        h.delete_alert = Some(Rc::new(move |req: &DeleteRequest| {
            if let (Some(m), Some(w)) = (m.upgrade(), w.upgrade()) {
                present_delete_alert(&m, &w, req);
            }
        }));
        h.pick_folder = Some(Rc::new(|| {
            open_panel(&OpenPanelOptions::folder(t(Key::AppOpenFolder))).and_then(|v| v.into_iter().next())
        }));
        let mm = Rc::downgrade(&model);
        h.language_changed = Some(Rc::new(move || {
            if let Some(m) = mm.upgrade() {
                install_menu(&m);
            }
        }));
        let (mw, ww) = (Rc::downgrade(&model), Rc::downgrade(&window));
        h.theme_changed = Some(Rc::new(move || {
            if let (Some(m), Some(w)) = (mw.upgrade(), ww.upgrade()) {
                let scheme = sage_design::tokens::SageTheme::preferred_color_scheme(&m.theme.get());
                w.set_appearance(scheme);
            }
        }));
        h.activate = Some(Rc::new(show_main));
    }
    model.start();
    install_menu(&model);
    let window_ready = Instant::now();
    host.render_now();
    let first_frame = [platform - start, services_ready - platform, wired_at - services_ready, window_ready - wired_at, window_ready.elapsed()];

    let tray = (!invisible).then(|| Tray::new(&model, Rc::new(show_main)));
    let autoquit = kit_qa::hooks::autoquit_after().map(|s| Timer::once(s, nsapp::terminate));
    let app = Rc::new(App {
        model: model.clone(),
        window: window.clone(),
        host: host.clone(),
        tray,
        migrations: report,
        wired: RefCell::new(wired),
        first_frame,
        qa_delete: RefCell::new(None),
        launch_pending: Cell::new(false),
        _autoquit: autoquit,
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));

    // The window appears without being made key (LaunchServices activates the app); a hidden launch
    // (`open -j`, login item) orders it in on the first activation.
    let hidden = NSApplication::sharedApplication(mtm()).isHidden() || invisible;
    if hidden {
        app.launch_pending.set(true);
    } else {
        window.ns_window().orderFront(None);
    }
    // `SAGE_DEV_ACTIONS` live-QA step runner (no-op unless set).
    let status_app = app.clone();
    kit_qa::script::start_actions(kit_qa::script::Targets {
        window: window.clone(),
        host: host.clone(),
        status_menu: Box::new(move || status_app.tray.as_ref().map(|t| t.item.rebuild_now())),
        app: crate::qa::qa_app(model.clone()),
    });
}

/// (Re)builds the main menu (launch, language change, selection presence for ⌘⌫).
pub fn install_menu(model: &Rc<AppModel>) {
    nsapp::set_main_menu(crate::menu::main_menu(model, kit_platform::identity::get().app_name, Rc::new(show_main)));
}

/// Expose for wiring (`App` fields used by the QA runner).
pub fn main_window() -> Option<Rc<MainWindow>> {
    app().map(|a| a.window.clone())
}

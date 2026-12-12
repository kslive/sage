//! `Sage QA Probe` — the smallest kit-ui app that runs a kit-qa step script. Bundled by
//! `scripts/build-app.sh --flavor qa-probe` and driven by `scripts/live-qa.sh --self-test` /
//! `scripts/mem-bench.sh --self-test` to prove the harness (hidden launch, temp home, lock, screen
//! guard, defaults guard, stall detector, report, bundle cleanup) before Sage itself is runnable.
//!
//! Without a QA test hook (`SAGE_DEV_ACTIONS`, …) it exits at once: it never shows a window.
//!
//! App verbs (negative tests of the guards — each must make the harness report a failure):
//! * `probe-write-own-domain` — writes `qa.probe.leak` into the probe's real defaults domain
//!   (the defaults-unchanged guard must fail the launch);
//! * `probe-speck` — orders in a 2×2 pt, 2 %-alpha, click-through window at desktop level on the
//!   main display (the screen guard must kill the app; imperceptible on screen);
//! * `probe-stall-later:<ms>` — blocks the main thread for `<ms>` 0.2 s after the step (outside
//!   QA step time, so the heartbeat must record a stall).

use std::cell::RefCell;
use std::rc::Rc;

use kit_platform::identity::AppIdentity;
use kit_qa::script::{Targets, start_actions};
use kit_qa::{QaApp, QaConfig, StepResult};
use kit_ui::appkit::app::{self, ActivationPolicy, AppCallbacks};
use kit_ui::appkit::window::{MainWindow, WindowConfig};
use kit_ui::prelude::*;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSBackingStoreType, NSWindow, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect, NSSize};

static IDENTITY: AppIdentity = AppIdentity {
    bundle_id: "com.sage.app.rs.qa-probe",
    app_name: "Sage QA Probe",
    executable: "Sage QA Probe",
    dir_name: "Sage QA Probe",
    log_subsystem: "com.sage.app.rs.qa-probe",
    defaults_suite_env: "SAGE_DEFAULTS_SUITE",
    protected_domains: &["com.sage.app", "com.sage.app.rs"],
    temp_prefix: "sage-qa-probe",
    is_dev: true,
};

/// Same env prefix as Sage (`sage_app::qa`), so the harness drives both identically.
static QA: QaConfig = QaConfig { env_prefix: "SAGE", extra_hooks: &[], always_concealed: &[] };

/// `CGWindowLevelForKey(kCGDesktopWindowLevelKey)`.
const DESKTOP_WINDOW_LEVEL: isize = i32::MIN as isize + 20;

thread_local! {
    static SPECKS: RefCell<Vec<Retained<NSWindow>>> = const { RefCell::new(Vec::new()) };
    /// Own timers: `kit_qa::script::defer` drops pending timers when the runner schedules its next step.
    static TIMERS: RefCell<Vec<Timer>> = const { RefCell::new(Vec::new()) };
}

struct Probe;

impl QaApp for Probe {
    fn exec(&self, _t: &Rc<Targets>, verb: &str, arg: &str) -> Option<StepResult> {
        Some(match verb {
            "probe-write-own-domain" => {
                let d = kit_platform::prefs::domain(IDENTITY.bundle_id);
                d.set_bool("qa.probe.leak", true);
                d.synchronize();
                Ok(format!("wrote qa.probe.leak into {}", d.domain()))
            }
            "probe-speck" => speck(),
            "probe-stall-later" => match arg.parse::<u64>() {
                Ok(ms) => {
                    let t = Timer::once(0.2, move || std::thread::sleep(std::time::Duration::from_millis(ms)));
                    TIMERS.with(|v| v.borrow_mut().push(t));
                    Ok(format!("main thread blocks {ms} ms in 0.2 s"))
                }
                Err(_) => Err(format!("bad ms {arg:?}")),
            },
            _ => return None,
        })
    }

    fn describe(&self) -> String {
        "probe".into()
    }
}

fn speck() -> StepResult {
    let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
    let rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(2.0, 2.0));
    // SAFETY: designated initializer with valid arguments; the window is kept alive in SPECKS.
    let w = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false)
    };
    // SAFETY: we keep our own strong reference.
    unsafe { w.setReleasedWhenClosed(false) };
    w.setAlphaValue(0.02);
    w.setIgnoresMouseEvents(true);
    w.setCanHide(false);
    w.setLevel(DESKTOP_WINDOW_LEVEL);
    w.orderFrontRegardless();
    SPECKS.with(|s| s.borrow_mut().push(w));
    Ok("2×2 pt speck ordered in at desktop level".into())
}

fn launch() {
    let count = State::new(0u32);
    let host = Host::new({
        let count = count.clone();
        move || {
            let c = count.clone();
            VStack::new(views![
                Text::new("Sage QA probe"),
                Text::new(format!("count {}", count.get())),
                Button::new(move || c.set(c.get() + 1), Text::new("Count").padding(6.0)),
            ])
            .spacing(8.0)
            .padding(24.0)
        }
    });
    // No frame autosave: AppKit would write `NSWindow Frame …` into the real domain (cfprefsd
    // ignores the temp home) — the defaults guard rightly fails that.
    let cfg = WindowConfig {
        autosave_name: None,
        ..WindowConfig::main_hidden_titlebar(IDENTITY.app_name, NSSize::new(480.0, 320.0), NSSize::new(480.0, 320.0))
    };
    let window = Rc::new(MainWindow::new(&cfg, &host.ns_view()));
    window.order_back();
    start_actions(Targets { window, host, status_menu: Box::new(|| None), app: Box::new(Probe) });
}

fn main() {
    kit_platform::identity::install(&IDENTITY);
    kit_qa::install(&QA);
    if !kit_qa::hooks::test_hook_active() {
        eprintln!("Sage QA Probe runs only under scripts/live-qa.sh / mem-bench.sh (no SAGE_DEV_ACTIONS): exiting");
        return;
    }
    kit_qa::hooks::require_test_home();
    app::set_activation_policy(ActivationPolicy::Accessory);
    app::run(launch, AppCallbacks::default());
}

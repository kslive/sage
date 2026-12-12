//! The `<PREFIX>_DEV_ACTIONS` step runner (ported from ember-rs `ember-app/src/dev.rs`): after
//! launch the app calls [`start_actions`], which drives it one step per run-loop turn (`;`
//! separated, `,` only when the script has no `;` since `click:x,y` contains a comma).
//!
//! Runner verbs: `wait:<s>` pauses, `wait:<condition>` polls [`QaApp::wait`] every 0.25 s,
//! `until:<s>:<step>` retries a step (also `wait:<condition>` and multi-turn verbs) every 0.25 s
//! until it passes or `s` seconds elapse, `quit`
//! terminates through the app's normal quit path, `snap:<name>` writes a PNG of the live main
//! window to [`crate::hooks::snap_dir`], `mark:<label>` writes a bench mark ([`hooks::mark`]),
//! `relief` runs a malloc pressure relief and marks `relief:<bytes>`. Every other step goes to the app's verbs first
//! ([`QaApp::exec`] / [`QaApp::start_async`]), then to the generic verbs ([`crate::verbs`]).
//! Each step is traced (os_log `lifecycle`) and its outcome recorded (os_log `qa` and the
//! `<PREFIX>_QA_RESULTS` file).

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;

use kit_ui::appkit::MainWindow;
use kit_ui::prelude::*;
use objc2::rc::Retained;
use objc2_app_kit::{NSBitmapImageFileType, NSMenu};
use objc2_foundation::NSDictionary;

use crate::hooks::{self, trace};
use crate::{DoneFn, QaApp, StepResult, config, verbs};

thread_local! {
    /// The live step timers. A timer is never dropped from inside its own callback: scheduling the
    /// next one drops only those that fired before the current (last) one, so long polling
    /// scripts (`wait:<condition>`) don't accumulate timers.
    static ACTION_TIMERS: std::cell::RefCell<Vec<Timer>> = const { std::cell::RefCell::new(Vec::new()) };
    /// (step index, first run) of the running step (polling steps run several times).
    static STEP_START: std::cell::Cell<Option<(usize, Instant)>> = const { std::cell::Cell::new(None) };
}

/// What the script drives: the live main window and its root host, the status-item menu
/// (rebuilt as on open; `None` when the app has none) and the app's own verbs.
pub struct Targets {
    pub window: Rc<MainWindow>,
    pub host: Host,
    pub status_menu: Box<dyn Fn() -> Option<Retained<NSMenu>>>,
    pub app: Box<dyn QaApp>,
}

struct Script {
    t: Rc<Targets>,
    steps: Vec<String>,
}

/// Script text → steps: `;`-separated, or `,`-separated when there is no `;`; trimmed, empty
/// steps dropped.
pub fn split_steps(script: &str) -> Vec<String> {
    let sep = if script.contains(';') { ';' } else { ',' };
    script.split(sep).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// Starts the `<PREFIX>_DEV_ACTIONS` script (no-op when unset). Main thread, after the main
/// window exists.
pub fn start_actions(targets: Targets) {
    let Ok(script) = std::env::var(config().env("DEV_ACTIONS")) else { return };
    let steps = split_steps(&script);
    verbs::init();
    schedule(&Rc::new(Script { t: Rc::new(targets), steps }), 0, 0.0);
}

/// Runs `f` on the main run loop after `delay` s (common modes, so also during tracking loops).
pub fn defer(delay: f64, f: impl Fn() + 'static) {
    let timer = Timer::once(delay, f);
    ACTION_TIMERS.with(|v| {
        let mut v = v.borrow_mut();
        let fired = v.len().saturating_sub(1);
        v.drain(..fired);
        v.push(timer);
    });
}

fn schedule(s: &Rc<Script>, idx: usize, delay: f64) {
    let s = s.clone();
    defer(delay, move || run_step(&s, idx));
}

/// Records the step's outcome and schedules the next one.
fn finish(s: &Rc<Script>, idx: usize, t0: Instant, r: StepResult, delay: f64) {
    verbs::record(idx, &s.steps[idx], &r, t0.elapsed());
    schedule(s, idx + 1, delay);
}

fn run_step(s: &Rc<Script>, idx: usize) {
    let Some(step) = s.steps.get(idx) else {
        verbs::finish_script();
        trace("dev-actions: done");
        return;
    };
    let t0 = match STEP_START.get() {
        Some((i, t0)) if i == idx => t0,
        _ => {
            trace(&format!("dev-actions: {step}"));
            verbs::set_current(step);
            let now = Instant::now();
            STEP_START.set(Some((idx, now)));
            now
        }
    };
    let busy = Instant::now();
    let (verb, arg) = step.split_once(':').unwrap_or((step.as_str(), ""));
    match verb {
        "wait" => match arg.parse::<f64>() {
            Ok(secs) => finish(s, idx, t0, Ok(String::new()), secs),
            Err(_) if arg.is_empty() => finish(s, idx, t0, Ok(String::new()), 0.0),
            Err(_) => match s.t.app.wait(arg) {
                Some(true) => finish(s, idx, t0, Ok(arg.into()), 0.0),
                Some(false) => schedule(s, idx, 0.25),
                None => finish(s, idx, t0, Err(format!("unknown wait condition {arg}")), 0.0),
            },
        },
        // Terminating may exit inside `terminate` (nothing to drain): record and close the script
        // first.
        "quit" => {
            verbs::record(idx, step, &Ok("terminate requested".into()), t0.elapsed());
            verbs::finish_script();
            trace("dev-actions: quit");
            kit_ui::appkit::app::terminate();
        }
        "until" => {
            let parsed = arg.split_once(':').and_then(|(secs, inner)| Some((secs.parse::<f64>().ok()?, inner)));
            match parsed {
                None => finish(s, idx, t0, Err("expected until:<seconds>:<step>".into()), 0.0),
                Some((secs, inner)) => run_until(s, idx, t0, secs, inner),
            }
        }
        _ => {
            // Multi-turn verbs: the app's win over the generic ones. A `start_async` that returns
            // `false` drops its completion uncalled.
            let done = || -> DoneFn {
                let s = s.clone();
                Box::new(move |r| finish(&s, idx, t0, r, 0.0))
            };
            if !s.t.app.start_async(&s.t, verb, arg, done()) && !verbs::start_async(&s.t, verb, arg, done()) {
                let r = exec(&s.t, step);
                finish(s, idx, t0, r, 0.0);
            }
        }
    }
    verbs::add_self_time(busy.elapsed());
}

/// One attempt of `until:<secs>:<inner>`: a `wait:<condition>` is polled through [`QaApp::wait`],
/// a multi-turn verb (app or generic `start_async`) is started and judged on completion, anything
/// else runs synchronously. A failed attempt is retried after 0.25 s until `secs` have elapsed
/// since the step began.
fn run_until(s: &Rc<Script>, idx: usize, t0: Instant, secs: f64, inner: &str) {
    if let Some(cond) = wait_condition(inner) {
        return match s.t.app.wait(cond) {
            Some(true) => finish(s, idx, t0, Ok(cond.into()), 0.0),
            Some(false) => settle_until(s, idx, t0, secs, Err(format!("{cond} not reached"))),
            None => finish(s, idx, t0, Err(format!("unknown wait condition {cond}")), 0.0),
        };
    }
    let (verb, arg) = inner.split_once(':').unwrap_or((inner, ""));
    let done = || -> DoneFn {
        let s = s.clone();
        Box::new(move |r| settle_until(&s, idx, t0, secs, r))
    };
    if !s.t.app.start_async(&s.t, verb, arg, done()) && !verbs::start_async(&s.t, verb, arg, done()) {
        settle_until(s, idx, t0, secs, exec(&s.t, inner));
    }
}

fn settle_until(s: &Rc<Script>, idx: usize, t0: Instant, secs: f64, r: StepResult) {
    match r {
        Err(_) if t0.elapsed().as_secs_f64() < secs => schedule(s, idx, 0.25),
        Err(e) => finish(s, idx, t0, Err(format!("not within {secs} s: {e}")), 0.0),
        ok => finish(s, idx, t0, ok, 0.0),
    }
}

/// `wait:<condition>` → the condition (`wait:<seconds>` and a bare `wait` are pauses: `None`).
fn wait_condition(step: &str) -> Option<&str> {
    match step.split_once(':') {
        Some(("wait", c)) if !c.is_empty() && c.parse::<f64>().is_err() => Some(c),
        _ => None,
    }
}

/// One synchronous step: app verbs, `snap:`, then the generic verbs.
fn exec(t: &Rc<Targets>, step: &str) -> StepResult {
    let (verb, arg) = step.split_once(':').unwrap_or((step, ""));
    if let Some(r) = t.app.exec(t, verb, arg) {
        return r;
    }
    match verb {
        "snap" => snap_window(t, arg).map(|p| p.display().to_string()),
        "mark" => {
            hooks::mark(arg);
            Ok(String::new())
        }
        "relief" => {
            let freed = hooks::relieve();
            hooks::mark(&format!("relief:{freed}"));
            Ok(format!("{freed} bytes released"))
        }
        _ => verbs::exec(t, verb, arg).unwrap_or_else(|| Err(format!("unknown step {step}"))),
    }
}

/// PNG of the live main window content (`cacheDisplayInRect:` of the host view: the live layer
/// tree's model values incl. native subviews; CA filters/shadows are not drawn) →
/// `<snap dir>/<name>.png`.
pub fn snap_window(t: &Targets, name: &str) -> Result<PathBuf, String> {
    let dir = hooks::snap_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let view = t.host.ns_view();
    let bounds = view.bounds();
    let rep = view.bitmapImageRepForCachingDisplayInRect(bounds).ok_or("no bitmap rep")?;
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    // SAFETY: empty properties dictionary of the documented type.
    let data = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
        .ok_or("PNG encoding failed")?;
    let path = dir.join(format!("{name}.png"));
    std::fs::write(&path, data.to_vec()).map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::{split_steps, wait_condition};

    #[test]
    fn steps_split_on_semicolons_first() {
        assert_eq!(split_steps("route:settings; wait:2 ;click:10,20;;"), ["route:settings", "wait:2", "click:10,20"]);
        assert_eq!(split_steps("route:home,wait:1, quit"), ["route:home", "wait:1", "quit"]);
        assert!(split_steps("  ").is_empty());
    }

    #[test]
    fn until_polls_wait_conditions_not_pauses() {
        assert_eq!(wait_condition("wait:idle"), Some("idle"));
        assert_eq!(wait_condition("wait:chat-idle"), Some("chat-idle"));
        assert_eq!(wait_condition("wait:2"), None);
        assert_eq!(wait_condition("wait:0.5"), None);
        assert_eq!(wait_condition("wait"), None);
        assert_eq!(wait_condition("assert-file:a.md"), None);
    }
}

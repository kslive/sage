//! Dev test hooks (ported from ember-rs `ember-app/src/dev.rs`), named `<PREFIX>_*` after
//! [`crate::QaConfig::env_prefix`]:
//! * `<PREFIX>_DEV_ACTIONS="route:settings;wait:2;…"` — the QA step script ([`crate::script`]).
//! * `<PREFIX>_QA_RESULTS=<file>` — JSON-lines step results ([`crate::verbs`]); also turns on
//!   the QA-run guards (external opens suppressed, concealed windows, offscreen park).
//! * `<PREFIX>_AUTOQUIT_AFTER=<seconds>` — the app terminates after N s through its normal quit
//!   path (the app schedules it from [`autoquit_after`]); enables lifecycle tracing.
//! * `<PREFIX>_NO_PROMPTS=1` — the app swaps in prompt-free platform services ([`no_prompts`]).
//! * `<PREFIX>_SMOKE_SNAPSHOT=<dir>` — the app renders its smoke PNGs offscreen and exits
//!   ([`smoke_dir`], [`write_png`], [`menu_titles`]).
//! * `<PREFIX>_DEV_SNAP_DIR=<dir>` — where `snap:`/`dump:`/`snap-others:` write ([`snap_dir`]).
//! * `<PREFIX>_BENCH_MARKS=<file>` — `mark:<label>` (and the app's own [`mark`] calls) append
//!   `<label> <unix time>` lines there (`scripts/lib/mem-bench.sh` phases).
//!
//! Every hook run must use a throwaway home ([`require_test_home`]) and the app's defaults
//! suite (`identity.defaults_suite_env`): cfprefsd keys the standard domain by the real home.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use kit_platform::log::Logger;
use kit_ui::prelude::*;

use crate::config;

/// Hook suffixes every app has (`<PREFIX>_<suffix>`).
const BUILTIN_HOOKS: [&str; 4] = ["DEV_ACTIONS", "AUTOQUIT_AFTER", "SMOKE_SNAPSHOT", "NO_PROMPTS"];

static TRACE: LazyLock<bool> =
    LazyLock::new(|| ["AUTOQUIT_AFTER", "DEV_ACTIONS"].iter().any(|k| std::env::var_os(config().env(k)).is_some()));

/// Logs a lifecycle step to os_log (category `lifecycle`) when `<PREFIX>_AUTOQUIT_AFTER` or
/// `<PREFIX>_DEV_ACTIONS` is set.
pub fn trace(step: &str) {
    if *TRACE {
        Logger::new("lifecycle").notice(step);
    }
}

/// `<PREFIX>_NO_PROMPTS=1`: the app must use services that cannot prompt or register
/// (notifications, calendar, login item, keychain, microphone).
pub fn no_prompts() -> bool {
    std::env::var(config().env("NO_PROMPTS")).is_ok_and(|v| v == "1")
}

/// `<PREFIX>_AUTOQUIT_AFTER=<seconds>` (non-negative).
pub fn autoquit_after() -> Option<f64> {
    std::env::var(config().env("AUTOQUIT_AFTER")).ok()?.parse::<f64>().ok().filter(|s| *s >= 0.0)
}

/// Every env var that makes this run a test-hook run.
pub fn hook_vars() -> Vec<String> {
    let c = config();
    BUILTIN_HOOKS.iter().map(|k| c.env(k)).chain(c.extra_hooks.iter().map(|k| k.to_string())).collect()
}

/// A dev test hook is active for this run.
pub fn test_hook_active() -> bool {
    hook_vars().iter().any(|k| std::env::var_os(k).is_some())
}

/// The account's home from the passwd database (`getpwuid`): unlike `NSHomeDirectory`/`HOME`,
/// it is not redirected by `CFFIXED_USER_HOME`.
pub fn real_home() -> Option<PathBuf> {
    /// `struct passwd` (macOS `<pwd.h>`).
    #[repr(C)]
    struct Passwd {
        pw_name: *mut std::ffi::c_char,
        pw_passwd: *mut std::ffi::c_char,
        pw_uid: u32,
        pw_gid: u32,
        pw_change: i64,
        pw_class: *mut std::ffi::c_char,
        pw_gecos: *mut std::ffi::c_char,
        pw_dir: *mut std::ffi::c_char,
        pw_shell: *mut std::ffi::c_char,
        pw_expire: i64,
    }
    unsafe extern "C" {
        fn getuid() -> u32;
        fn getpwuid(uid: u32) -> *mut Passwd;
    }
    // SAFETY: libc calls on the main thread before any other thread uses getpw*; the returned
    // record and its strings stay valid until the next getpw* call, and are copied right away.
    unsafe {
        let pw = getpwuid(getuid());
        if pw.is_null() || (*pw).pw_dir.is_null() {
            return None;
        }
        let dir = std::ffi::CStr::from_ptr((*pw).pw_dir);
        Some(PathBuf::from(std::ffi::OsStr::from_encoded_bytes_unchecked(dir.to_bytes())))
    }
}

/// `HOME` and `CFFIXED_USER_HOME` both point at the same directory, which is not the account's
/// real home.
fn home_isolated(home: Option<&Path>, fixed: Option<&Path>, real: Option<&Path>) -> bool {
    match (fixed, real) {
        (Some(f), Some(r)) => f != r && home == Some(f),
        _ => false,
    }
}

/// Every dev test hook must run in a throwaway home: `HOME`/`CFFIXED_USER_HOME` relocate the
/// app's data and caches. (They do NOT relocate the standard defaults domain — cfprefsd keys it
/// by the real home — so hook runs also set the app's defaults suite env var and skip window-frame
/// autosave.) A hook launched against the real home would write test data into the user's
/// files, so the process refuses to start instead (exit 2). Call first thing in `main`, after
/// installing the identity and [`crate::QaConfig`].
pub fn require_test_home() {
    let Some(hook) = hook_vars().into_iter().find(|k| std::env::var_os(k).is_some()) else { return };
    let fixed = std::env::var_os("CFFIXED_USER_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if !home_isolated(home.as_deref(), fixed.as_deref(), real_home().as_deref()) {
        let msg = format!("{hook} needs a temp home: launch with CFFIXED_USER_HOME=<tmp> HOME=<tmp> (refusing to touch the real home)");
        Logger::new("lifecycle").notice(&msg);
        eprintln!("{msg}");
        std::process::exit(2);
    }
}

/// `<label> <unix seconds>` appended to `$<PREFIX>_BENCH_MARKS` (no-op when unset): the phase
/// boundaries `scripts/lib/mem-bench.sh` waits for and splits its timeline at.
pub fn mark(label: &str) {
    let Some(path) = std::env::var_os(config().env("BENCH_MARKS")) else { return };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write as _;
        let _ = writeln!(f, "{label} {now:.3}");
    }
}

/// `malloc_zone_pressure_relief(NULL, 0)` (what the system runs under memory pressure): bytes
/// released — measures how much of the footprint is free-but-dirty malloc pages.
pub fn relieve() -> usize {
    unsafe extern "C" {
        fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
    }
    // SAFETY: NULL zone = all zones; goal 0 = release as much as possible.
    unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) }
}

/// `$<PREFIX>_DEV_SNAP_DIR`, default `~/Library/Logs/<identity dir_name>/snaps` (inside the temp
/// home of a hook run).
pub fn snap_dir() -> PathBuf {
    if let Some(d) = std::env::var_os(config().env("DEV_SNAP_DIR")) {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    home.join("Library/Logs").join(kit_platform::identity::get().dir_name).join("snaps")
}

/// `<PREFIX>_SMOKE_SNAPSHOT=<dir>`, or `None`. Smoke runs never touch the user's defaults domain:
/// unless the identity's suite env var is set, it is pointed at `<bundle_id>.smoke-tests`.
///
/// # Safety
/// Mutates the process environment: call before any other thread exists (first thing in `main`).
pub unsafe fn smoke_dir() -> Option<PathBuf> {
    let dir = std::env::var_os(config().env("SMOKE_SNAPSHOT"))?;
    let id = kit_platform::identity::get();
    if std::env::var_os(id.defaults_suite_env).is_none() {
        // SAFETY: the caller guarantees a single-threaded process.
        unsafe { std::env::set_var(id.defaults_suite_env, format!("{}.smoke-tests", id.bundle_id)) };
    }
    Some(PathBuf::from(dir))
}

/// Offscreen snapshot of `view` (scale 2) → `<dir>/<name>.png`.
pub fn write_png(dir: &Path, name: &str, view: View, proposal: Option<Size>, scheme: ColorScheme) -> Result<PathBuf, String> {
    let opts = SnapshotOptions { proposal, scale: 2.0, color_scheme: scheme, time: None };
    let img = snapshot(view, &opts)?;
    let path = dir.join(format!("{name}.png"));
    img.write_png(&path)?;
    Ok(path)
}

/// Menu titles (`build_menu` → `NSMenu`, never shown); separators as `---`.
pub fn menu_titles(items: &[MenuItem]) -> Vec<String> {
    let menu = build_menu(items);
    menu.itemArray().iter().map(|i| if i.isSeparatorItem() { "---".to_string() } else { i.title().to_string() }).collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn hook_vars_cover_builtins_and_extras() {
        crate::test_support::install();
        let v = hook_vars();
        for k in ["KIT_QA_TEST_DEV_ACTIONS", "KIT_QA_TEST_AUTOQUIT_AFTER", "KIT_QA_TEST_SMOKE_SNAPSHOT", "KIT_QA_TEST_NO_PROMPTS", "KIT_QA_TEST_BENCH"] {
            assert!(v.iter().any(|x| x == k), "{k} missing from {v:?}");
        }
        assert!(!test_hook_active());
    }

    #[test]
    fn isolation_needs_matching_temp_home() {
        let (tmp, real) = (Some(Path::new("/tmp/qa-home")), Some(Path::new("/Users/someone")));
        assert!(home_isolated(tmp, tmp, real));
        assert!(!home_isolated(real, tmp, real), "HOME must equal CFFIXED_USER_HOME");
        assert!(!home_isolated(real, real, real), "the real home is not isolated");
        assert!(!home_isolated(tmp, None, real));
        assert!(!home_isolated(tmp, tmp, None));
    }

    #[test]
    fn real_home_is_absolute() {
        assert!(real_home().is_some_and(|h| h.is_absolute()));
    }

    #[test]
    fn snap_dir_defaults_under_logs() {
        crate::test_support::install();
        let d = snap_dir();
        assert!(d.ends_with(Path::new("Library/Logs").join(kit_platform::identity::get().dir_name).join("snaps")), "{}", d.display());
    }
}

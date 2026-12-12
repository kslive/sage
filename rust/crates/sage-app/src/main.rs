//! `Sage` binary. The identity is installed before anything touches paths, prefs or logging.

use std::io::Write;

fn main() {
    let start = std::time::Instant::now();
    kit_platform::identity::install(sage_app::flavor::IDENTITY);
    kit_qa::install(&sage_app::qa::QA_CONFIG);
    // A test-hook run against the real home exits here (never touches the owner's data).
    kit_qa::hooks::require_test_home();
    // Redirecting HOME does not move cfprefsd's application domain. A release
    // smoke test must also select its own defaults suite before the first read.
    #[cfg(feature = "prod")]
    if kit_qa::hooks::test_hook_active()
        && !std::env::var("SAGE_DEFAULTS_SUITE").is_ok_and(|suite| {
            suite.strip_prefix("com.sage.app.rs.OTA.").is_some_and(|id| {
                id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
            })
        })
    {
        eprintln!("Release QA needs a separate OTA test suite");
        std::process::exit(2);
    }
    // Debug builds panic on vault I/O on the main thread (`Vault::flush_write` is the quit/switch exception).
    sage_vault::forbid_main_thread_io();
    install_panic_hook();
    sage_app::lifecycle::run(start)
}

/// A panic looks like a Swift crash: logged (os_log `panic` + `~/Library/Logs/<dir>/panic.log`) and then
/// `abort()` so macOS writes a crash report. Panics inside a kit-ui AppKit entry point that contains them
/// (`kit_ui::guard::contain`) are only logged; the entry point recovers.
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".into());
        let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())).unwrap_or_default();
        let thread = std::thread::current();
        let thread = thread.name().unwrap_or("<unnamed>");
        let backtrace = std::backtrace::Backtrace::force_capture();
        let report = format!("panic on thread '{thread}' at {location}: {msg}\n{backtrace}");
        kit_platform::log::Logger::new("panic").error(&report);
        eprintln!("{report}");
        if let Some(home) = std::env::var_os("HOME") {
            let dir = std::path::Path::new(&home).join("Library/Logs").join(kit_platform::identity::get().dir_name);
            let _ = std::fs::create_dir_all(&dir);
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("panic.log")) {
                let _ = writeln!(f, "--- {:?}\n{report}", std::time::SystemTime::now());
            }
        }
        if kit_ui::guard::is_containing() {
            return;
        }
        std::process::abort();
    }));
}

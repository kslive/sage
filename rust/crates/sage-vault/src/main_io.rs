//! "No file I/O on the main thread" (ARCHITECTURE §5), asserted in debug builds once the app opts in
//! with [`forbid_main_thread_io`] (CLI tools such as sage-eval run vault code on their process main
//! thread legitimately). The single sanctioned exception is [`crate::Vault::flush_write`]
//! (`EditorSession::flush_save` on switch/quit).

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

static FORBID: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ALLOWED: Cell<bool> = const { Cell::new(false) };
}

/// Called by `sage-app` at startup: from now on, debug builds panic when a vault operation touching the
/// file system runs on the main thread.
pub fn forbid_main_thread_io() {
    FORBID.store(true, Ordering::Relaxed);
}

#[inline]
pub(crate) fn check(op: &'static str) {
    #[cfg(debug_assertions)]
    if FORBID.load(Ordering::Relaxed) && !ALLOWED.with(Cell::get) && kit_platform::main_thread::is_main_thread() {
        panic!("sage-vault: file I/O on the main thread ({op}); run it on a worker");
    }
    #[cfg(not(debug_assertions))]
    let _ = op;
}

/// Runs `f` with the main-thread check lifted (flush on quit/switch only).
pub(crate) fn allow<R>(f: impl FnOnce() -> R) -> R {
    let prev = ALLOWED.with(|a| a.replace(true));
    let r = f();
    ALLOWED.with(|a| a.set(prev));
    r
}

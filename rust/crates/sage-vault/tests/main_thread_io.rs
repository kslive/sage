//! `harness = false`: `main` runs on the process main thread, which is what the debug-build
//! "no file I/O on main" assertion guards (ARCHITECTURE §5).

use std::panic;

use sage_vault::{RelPath, Vault, VaultOptions};

fn main() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.md"), "x").unwrap();
    assert!(kit_platform::main_thread::is_main_thread(), "harness=false test must run on the main thread");
    let vault = Vault::open_with(dir.path(), VaultOptions { watch: false, ..VaultOptions::default() }).unwrap();
    let a = RelPath::new("a.md").unwrap();

    // Before the app opts in, CLI-style callers may do I/O on their main thread.
    assert_eq!(vault.read(&a).unwrap().text, "x");

    sage_vault::forbid_main_thread_io();
    let hook = panic::take_hook();
    panic::set_hook(Box::new(|_| {}));
    let read = panic::catch_unwind(panic::AssertUnwindSafe(|| vault.read(&a)));
    let write = panic::catch_unwind(panic::AssertUnwindSafe(|| vault.write_atomic(&a, "y", None)));
    panic::set_hook(hook);
    if cfg!(debug_assertions) {
        assert!(read.is_err(), "read on main must panic in debug builds");
        assert!(write.is_err(), "write on main must panic in debug builds");
    } else {
        assert!(read.is_ok() && write.is_ok());
    }

    // The sanctioned exception: flush on switch/quit.
    vault.flush_write(&a, "flushed", None).unwrap();
    assert_eq!(std::fs::read_to_string(dir.path().join("a.md")).unwrap(), "flushed");

    // Off main is always fine.
    let v2 = vault.clone();
    let t = std::thread::spawn(move || v2.read(&RelPath::new("a.md").unwrap()).unwrap().text);
    assert_eq!(t.join().unwrap(), "flushed");
    println!("main_thread_io: ok");
}

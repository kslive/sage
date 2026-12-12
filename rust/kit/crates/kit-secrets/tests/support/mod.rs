//! Test scratch that cleans up after itself: removed on drop, also when a test panics.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex, PoisonError};

use kit_platform::prefs::{self, Defaults};

/// `$TMPDIR/kit-secret-tests-<pid>-<name>` (absent at first), removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> TempDir {
        let d = std::env::temp_dir().join(format!("kit-secret-tests-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        TempDir(d)
    }
}

impl Deref for TempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const SUITE: &str = "dev.kslive.kit.secrets-tests";
static DEFAULTS: LazyLock<Defaults> = LazyLock::new(|| Defaults::suite(SUITE).unwrap());
/// Tests currently holding a [`TestSuite`].
static USERS: Mutex<usize> = Mutex::new(0);

/// A use of the [`SUITE`] defaults (each test uses its own keys). When the last concurrent user
/// drops, every key is removed and the empty plist cfprefsd leaves behind
/// (`~/Library/Preferences/<suite>.plist`) is deleted.
pub struct TestSuite(());

impl TestSuite {
    pub fn new() -> TestSuite {
        *USERS.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        TestSuite(())
    }

    pub fn defaults(&self) -> &'static Defaults {
        &DEFAULTS
    }
}

impl Drop for TestSuite {
    fn drop(&mut self) {
        let mut users = USERS.lock().unwrap_or_else(PoisonError::into_inner);
        *users -= 1;
        if *users > 0 {
            return;
        }
        for k in prefs::persistent_domain_keys(SUITE) {
            DEFAULTS.remove(&k);
        }
        DEFAULTS.synchronize();
        // cfprefsd writes the emptied domain back as an empty plist seconds later; a client that
        // changes it and exits (`defaults`) flushes that write now, then the file can go.
        for args in [&["write", SUITE, "kit.flush", "1"][..], &["delete", SUITE]] {
            let _ = Command::new("/usr/bin/defaults").args(args).stderr(Stdio::null()).status();
        }
        if let Some(home) = std::env::var_os("HOME") {
            let _ = std::fs::remove_file(Path::new(&home).join(format!("Library/Preferences/{SUITE}.plist")));
        }
    }
}

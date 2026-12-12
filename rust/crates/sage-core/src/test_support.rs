//! Test helpers shared by Sage crates (`SageTestSupport` of 1.1.0): a test identity whose defaults go to
//! scratch suites (never `com.sage.app` / `com.sage.app.rs`, which it protects), and a scratch defaults
//! suite that is emptied and removed on drop.

use kit_platform::identity::{self, AppIdentity};
use kit_platform::prefs::{self, Defaults};

/// Identity for Sage tests: scratch dirs (`Sage Tests`), suite env `SAGE_DEFAULTS_SUITE`, and every real
/// app domain protected (any write to them panics).
pub const SAGE_TEST_IDENTITY: AppIdentity = AppIdentity {
    bundle_id: "dev.kslive.sage.tests",
    app_name: "Sage Tests",
    executable: "sage-tests",
    dir_name: "Sage Tests",
    log_subsystem: "dev.kslive.sage.tests",
    defaults_suite_env: "SAGE_DEFAULTS_SUITE",
    protected_domains: &[
        "com.sage.app",
        "com.sage.app.rs",
        "com.kslff.ember",
        "com.kslff.ember.rs",
    ],
    temp_prefix: "sage-tests",
    is_dev: true,
};

/// Installs [`SAGE_TEST_IDENTITY`] (idempotent; panics if another identity is installed).
pub fn install_identity() -> &'static AppIdentity {
    static ID: AppIdentity = SAGE_TEST_IDENTITY;
    identity::install(&ID);
    &ID
}

/// A unique `dev.kslive.sage.tests.<tag>.<uuid>` defaults suite; dropping the guard removes every key
/// and the plist. (A `kit_secrets::SecretStore` needs `&'static Defaults`: such tests keep one suite in
/// a `LazyLock` and call [`clear_suite`] at the end.)
pub struct ScratchSuite {
    name: String,
    defaults: Defaults,
}

impl ScratchSuite {
    pub fn new(tag: &str) -> ScratchSuite {
        let name = format!(
            "dev.kslive.sage.tests.{tag}.{}",
            uuid::Uuid::new_v4().simple()
        );
        let defaults = Defaults::suite(&name).expect("scratch defaults suite");
        ScratchSuite { name, defaults }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn defaults(&self) -> &Defaults {
        &self.defaults
    }
}

/// Removes every key of the suite `name` and its plist file. Going through cfprefsd matters: an unlink
/// alone is undone by cfprefsd's asynchronous write-back of the emptied domain (an empty 42-byte plist),
/// so the domain is deleted with `/usr/bin/defaults delete` first, then the file is unlinked.
pub fn clear_suite(name: &str, defaults: &Defaults) {
    for key in prefs::persistent_domain_keys(name) {
        defaults.remove(&key);
    }
    defaults.synchronize();
    let _ = std::process::Command::new("/usr/bin/defaults")
        .args(["delete", name])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if let Some(home) = std::env::var_os("HOME") {
        let _ = std::fs::remove_file(
            std::path::Path::new(&home)
                .join("Library/Preferences")
                .join(format!("{name}.plist")),
        );
    }
}

impl Drop for ScratchSuite {
    fn drop(&mut self) {
        clear_suite(&self.name, &self.defaults);
    }
}

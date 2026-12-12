//! App identity, injected once at startup (replaces Ember's compile-time `flavor`).
//!
//! The app picks one `&'static AppIdentity` (its own `prod`/`dev` cargo feature chooses the
//! const) and installs it as the first statement of `main`. Every kit path root, defaults domain,
//! log subsystem and temp-file prefix derives from it. App-specific settings that only one crate
//! needs (secret salt, updater repo, model roots, …) are passed to that crate's config instead.

use std::sync::OnceLock;

#[derive(Debug, PartialEq, Eq)]
pub struct AppIdentity {
    /// `CFBundleIdentifier`; also the UserDefaults domain, TCC and notification identity.
    pub bundle_id: &'static str,
    /// `CFBundleName` / `CFBundleDisplayName`.
    pub app_name: &'static str,
    /// `CFBundleExecutable` (process name in Activity Monitor).
    pub executable: &'static str,
    /// Directory name under `~/Library/Application Support` and `~/Library/Caches`.
    pub dir_name: &'static str,
    /// os_log subsystem (`Logger(subsystem:)`).
    pub log_subsystem: &'static str,
    /// Env var that redirects the app's defaults to a scratch suite (tests, live QA),
    /// e.g. `"SAGE_DEFAULTS_SUITE"`.
    pub defaults_suite_env: &'static str,
    /// Defaults domains this process must never write (dev flavor: the installed prod app's
    /// domain). A write panics; the suite env var may not name one of them either.
    pub protected_domains: &'static [&'static str],
    /// Prefix of files this process creates in `$TMPDIR` (`<prefix>-dl-<UUID>`, …).
    pub temp_prefix: &'static str,
    /// Side-by-side development flavor.
    pub is_dev: bool,
}

static INSTALLED: OnceLock<&'static AppIdentity> = OnceLock::new();

/// Installs the process identity. Call once, first thing in `main`. Installing the same identity
/// again is a no-op; installing a different one panics.
pub fn install(id: &'static AppIdentity) {
    let current = *INSTALLED.get_or_init(|| id);
    assert!(
        std::ptr::eq(current, id) || current == id,
        "kit_platform::identity already installed as {} (attempted {})",
        current.bundle_id,
        id.bundle_id
    );
}

/// The installed identity. Panics when nothing is installed (apps: call [`install`] first;
/// tests: [`install_for_tests`]).
pub fn get() -> &'static AppIdentity {
    try_get().expect("kit_platform::identity::install was not called (tests: identity::install_for_tests())")
}

/// The installed identity, if any.
pub fn try_get() -> Option<&'static AppIdentity> {
    INSTALLED.get().copied()
}

/// Identity used by kit's own tests and tools: scratch dirs/domains that belong to no shipped app.
pub const TEST_IDENTITY: AppIdentity = AppIdentity {
    bundle_id: "dev.kslive.kit.tests",
    app_name: "Kit Tests",
    executable: "kit-tests",
    dir_name: "Kit Tests",
    log_subsystem: "dev.kslive.kit.tests",
    defaults_suite_env: "KIT_DEFAULTS_SUITE",
    protected_domains: &["com.sage.app", "com.sage.app.rs", "com.kslff.ember", "com.kslff.ember.rs"],
    temp_prefix: "kit",
    is_dev: true,
};

/// Installs [`TEST_IDENTITY`] unless an identity is already installed; returns the installed one.
/// Idempotent, safe to call from every test.
pub fn install_for_tests() -> &'static AppIdentity {
    static TEST: AppIdentity = TEST_IDENTITY;
    INSTALLED.get_or_init(|| &TEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_is_idempotent_and_rejects_another_identity() {
        let id = install_for_tests();
        assert_eq!(get().bundle_id, id.bundle_id);
        install(id);
        static OTHER: AppIdentity = AppIdentity { bundle_id: "dev.kslive.other", ..TEST_IDENTITY };
        assert!(std::panic::catch_unwind(|| install(&OTHER)).is_err());
        assert_eq!(get().bundle_id, TEST_IDENTITY.bundle_id);
    }
}

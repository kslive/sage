//! `Settings` (the app's standard domain) redirected by `SAGE_DEFAULTS_SUITE`, with the plist value types
//! checked by `defaults read-type` (CFDate for `sage.update.lastcheck`, CFBoolean for Bools, CFNumber
//! real for widths) — what a downgraded 1.1.0 reads. One test per binary: the env var must be set before
//! the first `prefs::standard()` resolution.

use std::process::Command;
use std::time::{Duration, UNIX_EPOCH};

use sage_core::keys;
use sage_core::settings::Settings;
use sage_core::test_support::{ScratchSuite, install_identity};

fn read_type(domain: &str, key: &str) -> String {
    let out = Command::new("/usr/bin/defaults")
        .args(["read-type", domain, key])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn standard_domain_round_trip_keeps_cf_types() {
    install_identity();
    let suite = ScratchSuite::new("standard");
    // SAFETY: set before any thread reads the environment for prefs; this binary has a single test.
    unsafe { std::env::set_var("SAGE_DEFAULTS_SUITE", suite.name()) };
    assert_eq!(kit_platform::prefs::standard().domain(), suite.name());

    let date = UNIX_EPOCH + Duration::from_secs(1_765_000_000);
    Settings.set_update_last_check(Some(date));
    Settings.set_update_auto(false);
    Settings.set_onboarded(true);
    Settings.set_sidebar_width(316.8);
    Settings.set_language(sage_core::localization::AppLanguage::Ru);
    assert!(kit_platform::prefs::standard().synchronize());

    assert_eq!(Settings.update_last_check(), Some(date));
    assert!(!Settings.update_auto());
    assert_eq!(Settings.sidebar_width(), 316.8);
    assert_eq!(
        sage_core::localization::t(sage_core::localization::Key::CommonCancel),
        "Отмена"
    );

    assert_eq!(
        read_type(suite.name(), keys::UPDATE_LASTCHECK),
        "Type is date"
    );
    assert_eq!(
        read_type(suite.name(), keys::UPDATE_AUTO),
        "Type is boolean"
    );
    assert_eq!(read_type(suite.name(), keys::ONBOARDED), "Type is boolean");
    assert_eq!(
        read_type(suite.name(), keys::SIDEBAR_WIDTH),
        "Type is float"
    );
    assert_eq!(read_type(suite.name(), keys::LANGUAGE), "Type is string");
}

#[test]
#[should_panic(expected = "must never write")]
fn protected_domain_write_panics() {
    install_identity();
    let real = kit_platform::prefs::Defaults::suite("com.sage.app.rs").unwrap();
    sage_core::settings::SettingsOn::new(&real).set_onboarded(true);
}

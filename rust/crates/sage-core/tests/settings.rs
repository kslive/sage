//! Port of `SettingsStore/Tests/SettingsStoreTests.swift` (8 tests) on scratch defaults suites, plus the
//! 2.0 typed-key rules (missing ≠ false, CF types, notifications).

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use sage_core::git::GitSyncFrequency;
use sage_core::keys::{self, values};
use sage_core::settings::{SettingsOn, subscribe};
use sage_core::sidebar_prefs::SidebarSort;
use sage_core::test_support::ScratchSuite;
use sage_core::theme::{AccentPreset, AppTheme};

#[test]
fn test_defaults_fresh_suite() {
    let suite = ScratchSuite::new("fresh");
    let s = SettingsOn::new(suite.defaults());
    assert!(!s.onboarded());
    // 2.0: a fresh install defaults to Qwen3.5 4B (1.1.0: qwen3-4b-2507 → kept for onboarded 1.x users).
    assert_eq!(s.llm_model(), values::LLM_DEFAULT_2_0);
    assert_eq!(s.whisper_model_legacy(), None);
    assert!((s.ai_temp() - 0.7).abs() < 1e-4);
    assert_eq!(s.vault_path(), None);
    // "missing ≠ false" defaults of 1.1.0.
    assert!(s.launch_at_login() && s.spellcheck() && s.git_autosync() && s.update_auto());
    assert_eq!(s.launch_at_login_stored(), None);
    assert_eq!(s.git_freq(), GitSyncFrequency::OnChange);
    assert_eq!(s.theme_mode(), AppTheme::Auto);
    assert_eq!(s.theme_accent(), AccentPreset::GREEN);
    assert_eq!(s.deepseek_model(), "");
    assert_eq!(
        (s.sidebar_width(), s.outline_width(), s.settings_nav_width()),
        (246.0, 210.0, 210.0)
    );
    // 2.0 keys absent.
    assert_eq!(s.ai_engine(), None);
    assert!(!s.think_longer() && !s.chat_rail_open() && !s.outline_open());
    assert!(s.search_recents().is_empty());
    assert_eq!(s.speech_language(), "interface");
}

#[test]
fn onboarded_1x_user_without_model_keeps_swift_default() {
    let suite = ScratchSuite::new("m5");
    let s = SettingsOn::new(suite.defaults());
    s.set_onboarded(true);
    assert_eq!(s.llm_model(), values::LLM_DEFAULT_1X);
    assert_eq!(s.llm_model_stored(), None, "nothing written (migration M5)");
}

#[test]
fn test_persistence_roundtrip() {
    let suite = ScratchSuite::new("roundtrip");
    let s1 = SettingsOn::new(suite.defaults());
    s1.set_onboarded(true);
    s1.set_llm_model("qwen3-4b");
    s1.set_ai_temp(0.42);
    s1.set_vault(std::path::Path::new(
        "/tmp/vault-that-does-not-exist-sage-core",
    ));
    let s2 = SettingsOn::new(suite.defaults());
    assert!(s2.onboarded());
    assert_eq!(s2.llm_model(), "qwen3-4b");
    assert!((s2.ai_temp() - 0.42).abs() < 1e-4);
    assert_eq!(
        s2.vault_path().unwrap().to_str(),
        Some("/tmp/vault-that-does-not-exist-sage-core")
    );
}

#[test]
fn test_resolve_vault_url_from_path() {
    let suite = ScratchSuite::new("resolvepath");
    let s = SettingsOn::new(suite.defaults());
    assert_eq!(s.resolve_vault(), None);
    suite
        .defaults()
        .set_string(keys::VAULT_PATH, "/tmp/myvault");
    assert_eq!(s.resolve_vault().unwrap().to_str(), Some("/tmp/myvault"));
    suite.defaults().set_string(keys::VAULT_PATH, "");
    assert_eq!(s.resolve_vault(), None, "\"\" (1.1.0 default) = no vault");
}

#[test]
fn test_set_vault_stores_path_and_bookmark() {
    let suite = ScratchSuite::new("setvault");
    let s = SettingsOn::new(suite.defaults());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    s.set_vault(&path);
    assert_eq!(s.vault_path().as_deref(), Some(path.as_path()));
    assert!(
        s.vault_bookmark().is_some_and(|b| !b.is_empty()),
        "plain bookmark stored"
    );
    assert_eq!(s.resolve_vault().as_deref(), Some(path.as_path()));
    // The bookmark follows a rename (bookmark first, then path).
    let moved = path.with_file_name(format!(
        "{}-moved",
        path.file_name().unwrap().to_string_lossy()
    ));
    std::fs::rename(&path, &moved).unwrap();
    assert_eq!(s.resolve_vault().as_deref(), Some(moved.as_path()));
    std::fs::rename(&moved, &path).unwrap();
}

#[test]
fn test_transient_fields_not_persisted() {
    // 1.1.0 transient state (currentNotePath, currentSelection, deepseekConnected, cloudAIDown) has no key.
    for k in keys::ALL {
        assert!(k.starts_with("sage."), "{k}");
        assert!(
            !k.contains("current") && !k.contains("Connected") && !k.contains("Down"),
            "{k}"
        );
    }
}

#[test]
fn test_sidebar_sort_default_and_persistence() {
    let suite = ScratchSuite::new("sort");
    let s1 = SettingsOn::new(suite.defaults());
    assert_eq!(s1.sidebar_sort(), SidebarSort::Name);
    s1.set_sidebar_sort(SidebarSort::Modified);
    assert_eq!(
        SettingsOn::new(suite.defaults()).sidebar_sort(),
        SidebarSort::Modified
    );
    assert_eq!(
        suite.defaults().string(keys::SIDEBAR_SORT).as_deref(),
        Some("modified")
    );
}

#[test]
fn test_update_fields_defaults_and_persistence() {
    let suite = ScratchSuite::new("update");
    let s1 = SettingsOn::new(suite.defaults());
    assert!(s1.update_auto());
    assert_eq!(s1.update_last_check(), None);
    assert_eq!(s1.update_pending_version(), None);
    assert_eq!(s1.update_pending_path(), None);
    let date = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    s1.set_update_auto(false);
    s1.set_update_last_check(Some(date));
    s1.set_update_pending_version(Some("1.2.3"));
    s1.set_update_pending_path(Some("/tmp/staged/Sage.app"));
    let s2 = SettingsOn::new(suite.defaults());
    assert!(!s2.update_auto());
    assert_eq!(s2.update_last_check(), Some(date));
    assert_eq!(s2.update_pending_version().as_deref(), Some("1.2.3"));
    assert_eq!(
        s2.update_pending_path().as_deref(),
        Some("/tmp/staged/Sage.app")
    );
    // CF types stay 1.1.0's: lastcheck is a CFDate (not a number/string), Bools are CFBoolean.
    assert_eq!(suite.defaults().string(keys::UPDATE_LASTCHECK), None);
    assert_eq!(suite.defaults().bool(keys::UPDATE_AUTO), Some(false));
    s2.set_update_pending_version(None);
    assert!(
        !suite.defaults().contains(keys::UPDATE_PENDING_VERSION),
        "None removes the key"
    );
}

#[test]
fn typed_values_and_unknown_raw_values() {
    let suite = ScratchSuite::new("typed");
    let d = suite.defaults();
    let s = SettingsOn::new(d);
    d.set_string(keys::GIT_FREQ, "weekly");
    d.set_string(keys::THEME_MODE, "sepia");
    d.set_string(keys::THEME_ACCENT, "teal");
    d.set_string(keys::LANGUAGE, "de");
    assert_eq!(s.git_freq(), GitSyncFrequency::OnChange);
    assert_eq!(s.theme_mode(), AppTheme::Auto);
    assert_eq!(s.theme_accent(), AccentPreset::GREEN);
    assert_eq!(
        s.language_stored().as_deref(),
        Some("de"),
        "raw value kept for migrations"
    );
    s.set_git_freq(GitSyncFrequency::Hourly);
    s.set_theme_mode(AppTheme::Dark);
    s.set_theme_accent(&AccentPreset::PURPLE);
    s.set_search_recents(&["/v/a.md".to_owned(), "/v/b.md".to_owned()]);
    assert_eq!(d.string(keys::GIT_FREQ).as_deref(), Some("hourly"));
    assert_eq!(d.string(keys::THEME_MODE).as_deref(), Some("dark"));
    assert_eq!(d.string(keys::THEME_ACCENT).as_deref(), Some("purple"));
    assert_eq!(s.search_recents(), ["/v/a.md", "/v/b.md"]);
    // A Bool stored as a string is not a Bool (Swift `as? Bool`) → default applies.
    d.set_string(keys::GEN_LAUNCH, "NO");
    assert!(s.launch_at_login());
}

#[test]
fn setters_notify_subscribers() {
    let suite = ScratchSuite::new("notify");
    let s = SettingsOn::new(suite.defaults());
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let sub = subscribe(
        keys::AI_THINK_LONGER,
        Arc::new(move || {
            h.fetch_add(1, Ordering::SeqCst);
        }),
    );
    s.set_think_longer(true);
    s.set_chat_rail_open(true); // other key: not counted
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    drop(sub);
    s.set_think_longer(false);
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "dropped subscription is silent"
    );
}

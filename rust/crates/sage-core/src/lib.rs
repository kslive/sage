//! Sage domain logic without AppKit (specs/05 §4; ARCHITECTURE.md §6.1): CoreKit Domain/Utilities,
//! SettingsStore (typed prefs over `kit_platform::prefs`), Localization (generated en/ru tables),
//! MarkdownService, ReleaseNotes, Formatting, SidebarPrefs, AITaskRegistry state, AILinkResolver and
//! chat/editor link rules, EditorViewModel inline-intent rules, ThemeManager state, the Sage
//! `kit-secrets` configuration. Foundation is used where Swift's exact output depends on it (collation,
//! formatters, calendars, bookmarks); nothing here touches AppKit or the main thread.

pub mod chat_model;
pub mod formatting;
pub mod git;
pub mod inline_intent;
pub mod keys;
pub mod links;
pub mod localization;
pub mod markdown;
pub mod release_notes;
pub mod secrets;
pub mod settings;
pub mod sidebar_prefs;
pub mod tasks;
pub mod test_support;
pub mod text;
pub mod theme;
pub mod think;

mod foundation;

/// `CoreKit.appName`.
pub const APP_NAME: &str = "Sage";
/// `CFBundleShortVersionString` of this build (workspace version; `CoreKit.appVersion`).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// GitHub `<owner>/<repo>` of the OTA feed (`CoreKit.updatesRepo`).
pub const UPDATES_REPO: &str = "kslive/sage";

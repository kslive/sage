//! OTA updater over GitHub-release feeds, compatible with the Swift 1.x updaters' feeds
//! (ported from ember-updater). Everything app-specific — repo, User-Agent, defaults keys, temp
//! prefix, staging dir, notification title, expected bundle id, feed override — is passed in
//! through [`UpdaterConfig`]; prefs/bundle/notifications/localization go through [`UpdaterHost`].
//! API: `API.md`.

pub mod config;
pub mod engine;
pub mod host;
pub mod logic;
pub mod release_notes;
pub mod service;

pub use config::{UpdaterConfig, UpdaterKeys, feed_from_env};
pub use engine::UpdateEngine;
pub use host::{SystemHost, UpdaterHost, resolving_symlinks_in_path};
pub use logic::{UpdateChannel, UpdateError, UpdateLogic, UpdateProgress, UpdateRelease, UpdaterPhase, WhatsNewPlan};
pub use release_notes::{NotesLanguage, ReleaseNotes};
pub use service::{EventSink, UpdaterEvent, UpdaterService, UpdaterTimings, WhatsNew, error_key};

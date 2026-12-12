//! macOS platform services shared by every kit crate and app.
//!
//! `identity` is the single source of every bundle identifier, defaults domain and path root:
//! the app installs its `AppIdentity` first thing in `main` (`identity::install`).

pub mod format;
pub mod fsevents;
pub mod fswatch;
pub mod http;
pub mod hw;
pub mod identity;
pub mod keychain;
pub mod log;
pub mod login_item;
pub mod main_thread;
pub mod memory;
pub mod notify;
pub mod pasteboard;
pub mod paths;
pub mod prefs;
pub mod workspace;

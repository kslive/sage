//! OTA updater wiring (ARCHITECTURE.md §6.13, specs/03 §1–§5): `kit-updater` with Sage's 1.x identity — repo
//! `kslive/sage`, User-Agent `Sage-Updater`, the 1.1.0 defaults keys, `$TMPDIR/sage-update-<UUID>.zip`, staging
//! `<Application Support>/Sage/PendingUpdate` — Sage 1.x cadence (6 h throttle, 24 h poll, throttled launch check),
//! in-app toasts instead of system notifications (1.x never posted any), current-version fallback `"1.0.0"`.
//!
//! Engine = the Ember 2.0 updater (`.new/.bak` swap with rollback, self-heal, destination = the resolved running
//! bundle guarded by bundle id). 2.x checksum rule: sidecar first, labelled/bounded body hash, missing → error;
//! release bodies satisfy both rule sets (`scripts/release-check.sh`).
//!
//! Lifecycle (SageShell): [`start`] when the main shell is first shown (1.x ran its check from the shell's `.task`,
//! i.e. only after onboarding); forward `didBecomeActive` to `UpdaterService::did_become_active`; Settings › Updates
//! calls `check_in_background` on appear (1.x `.task`); [`apply_pending_on_quit`] in `applicationWillTerminate`
//! after the editor flush. The pending hand-off at launch is migration M1 ([`crate::migrations`]).

use std::sync::Arc;

use kit_platform::identity::AppIdentity;
use kit_updater::{EventSink, SystemHost, UpdaterConfig, UpdaterKeys, UpdaterPhase, UpdaterService, UpdaterTimings};
use sage_core::keys;
use sage_core::localization::{self, Key};

use crate::flavor::Flavor;

/// `UpdateService.swift:31`.
pub const USER_AGENT: &str = "Sage-Updater";
/// Feed override (any GitHub-shaped `/releases` URL). The dev flavor runs the updater only when it is set.
pub const FEED_ENV: &str = "SAGE_UPDATE_FEED";
/// `CoreKit.appVersion` fallback when `CFBundleShortVersionString` is missing.
pub const VERSION_FALLBACK: &str = "1.0.0";
/// kit-updater's "notification posted for version" key. Sage keeps notifications off, so it is never written.
pub const NOTIFIED_KEY: &str = "sage.update.notified";

/// 1.1.0 key names (`SettingsStore.swift:35-45`); `sage.whatsnew.version` doubles as kit's `last_announced`.
pub fn keys() -> UpdaterKeys {
    UpdaterKeys {
        auto_update: keys::UPDATE_AUTO.into(),
        last_check: keys::UPDATE_LASTCHECK.into(),
        pending_version: keys::UPDATE_PENDING_VERSION.into(),
        pending_path: keys::UPDATE_PENDING_PATH.into(),
        last_announced: keys::WHATSNEW_VERSION.into(),
        notified: NOTIFIED_KEY.into(),
        onboarded: keys::ONBOARDED.into(),
    }
}

/// The updater config of `identity`/`flavor`, or `None` when the updater is off (dev flavor without a feed
/// override). `feed_override` = `kit_updater::feed_from_env(FEED_ENV)` in the app.
pub fn config(identity: &AppIdentity, flavor: &Flavor, feed_override: Option<String>) -> Option<UpdaterConfig> {
    if !flavor.updater_enabled && feed_override.is_none() {
        return None;
    }
    let mut c = UpdaterConfig::new(identity, sage_core::UPDATES_REPO, USER_AGENT, keys());
    c.notify_available = false;
    c.feed_url = feed_override;
    Some(c)
}

/// Sage 1.x cadence (decisions: keep the 1.x cadence).
pub fn timings() -> UpdaterTimings {
    UpdaterTimings::sage_1x()
}

/// Production host: the identity's defaults domain (or `SAGE_DEFAULTS_SUITE`), `NSBundle.mainBundle`, Sage strings.
pub fn host() -> SystemHost {
    SystemHost { version_fallback: VERSION_FALLBACK, localize }
}

/// kit-updater string keys → Sage strings (`UpdaterViewModel.swift:161-174` for the 1.x cases).
pub fn localize(key: &str) -> String {
    let k = match key {
        "update.err.checksum" => Key::SettingsUpdateErrChecksum,
        "update.err.missingChecksum" => Key::SettingsUpdateErrMissingChecksum,
        "update.err.noApp" => Key::SettingsUpdateErrNoApp,
        "update.err.install" => Key::SettingsUpdateErrInstall,
        "update.err.translocated" => Key::SettingsUpdateErrTranslocated,
        // `update.err.network` and anything new: 1.x maps every other error to the network message.
        _ => Key::SettingsUpdateErrNetwork,
    };
    localization::t(k).to_owned()
}

/// Creates the service for the installed identity/flavor (`None` = updater off). Call once, when the main shell
/// is first shown. `sink` runs on worker threads with the updater's lock held: hop to main, never call back.
pub fn start(sink: EventSink) -> Option<UpdaterService> {
    let cfg = config(kit_platform::identity::get(), crate::flavor::FLAVOR, kit_updater::feed_from_env(FEED_ENV))?;
    Some(UpdaterService::new(Arc::new(host()), cfg, timings(), sink))
}

/// `applicationWillTerminate` → arm the swap of a staged update (relaunch off). No-op when the updater is off.
pub fn apply_pending_on_quit() {
    if let Some(cfg) = config(kit_platform::identity::get(), crate::flavor::FLAVOR, kit_updater::feed_from_env(FEED_ENV)) {
        UpdaterService::apply_pending_on_quit(&host(), &cfg);
    }
}

/// Toast action route (`RootView.swift:556-566`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastRoute {
    /// `.restartUpdate` → `UpdaterService::restart`.
    RestartUpdate,
    /// `.openUpdates` → Settings › Updates.
    OpenUpdates,
}

/// In-app toast for a background phase change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateToast {
    pub icon: &'static str,
    pub text: String,
    /// `true` = success styling (ready), `false` = info (available).
    pub success: bool,
    pub action_label: &'static str,
    pub route: ToastRoute,
}

/// `RootView.handleUpdatePhase`: ready → «✓ Update ready · Sage 2.0.1» + Restart; available (auto off) →
/// «↑ Update available · 2.0.1» + Open; other phases → no toast.
pub fn toast_for(phase: &UpdaterPhase) -> Option<UpdateToast> {
    match phase {
        UpdaterPhase::ReadyToInstall(r) => Some(UpdateToast {
            icon: "✓",
            text: format!("{} · {} {}", localization::t(Key::SettingsUpdateReadyTitle), sage_core::APP_NAME, r.version),
            success: true,
            action_label: localization::t(Key::SettingsRestartNow),
            route: ToastRoute::RestartUpdate,
        }),
        UpdaterPhase::Available(r) => Some(UpdateToast {
            icon: "↑",
            text: format!("{} · {}", localization::t(Key::SettingsUpdateAvailableTitle), r.version),
            success: false,
            action_label: localization::t(Key::SettingsOpenAction),
            route: ToastRoute::OpenUpdates,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flavor::{DEV_FLAVOR, DEV_IDENTITY, PROD_FLAVOR, PROD_IDENTITY};
    use kit_updater::{UpdateError, UpdateRelease, error_key};
    use sage_core::localization::AppLanguage;
    use std::time::Duration;

    #[test]
    fn prod_config_matches_1x_identity() {
        let c = config(&PROD_IDENTITY, &PROD_FLAVOR, None).expect("prod updater on");
        assert_eq!(c.github_feed_url(), "https://api.github.com/repos/kslive/sage/releases?per_page=20");
        assert_eq!(c.effective_feed_url(), c.github_feed_url());
        assert_eq!(c.user_agent, "Sage-Updater");
        assert_eq!(c.temp_prefix, "sage-update", "1.x temp zip: sage-update-<UUID>.zip");
        assert_eq!(c.bundle_id, "com.sage.app");
        assert!(c.staging_dir.ends_with("Library/Application Support/Sage/PendingUpdate"), "{:?}", c.staging_dir);
        assert!(!c.notify_available, "1.x never posted notifications; toasts only");
        let k = &c.keys;
        assert_eq!(
            [&k.auto_update, &k.last_check, &k.pending_version, &k.pending_path, &k.last_announced, &k.onboarded],
            [
                "sage.update.auto",
                "sage.update.lastcheck",
                "sage.update.pending.version",
                "sage.update.pending.path",
                "sage.whatsnew.version",
                "sage.onboarded"
            ]
        );
    }

    #[test]
    fn dev_flavor_updater_only_with_feed_override() {
        assert!(config(&DEV_IDENTITY, &DEV_FLAVOR, None).is_none());
        let c = config(&DEV_IDENTITY, &DEV_FLAVOR, Some("http://127.0.0.1:9/releases".into())).unwrap();
        assert_eq!(c.effective_feed_url(), "http://127.0.0.1:9/releases");
        assert_eq!(c.bundle_id, "com.sage.app.rs", "install guard = the dev bundle id, never com.sage.app");
        assert!(c.staging_dir.ends_with("Sage RS/PendingUpdate"));
        assert_eq!(c.temp_prefix, "sage-rs-update");
    }

    #[test]
    fn cadence_is_1x() {
        let t = timings();
        assert_eq!(t.background_interval, Duration::from_secs(6 * 3600));
        assert_eq!(t.poll_interval, Duration::from_secs(24 * 3600));
        assert!(!t.cold_launch_forced);
    }

    /// Language is process-global: every language-dependent assertion lives in this one test.
    #[test]
    fn strings_and_toasts_follow_1x() {
        localization::set_language(AppLanguage::En);
        let msg = |e: UpdateError| localize(error_key(&e));
        assert_eq!(msg(UpdateError::ChecksumMismatch), localization::t(Key::SettingsUpdateErrChecksum));
        assert_eq!(msg(UpdateError::NoAppInArchive), localization::t(Key::SettingsUpdateErrNoApp));
        assert_eq!(msg(UpdateError::InstallFailed("x".into())), localization::t(Key::SettingsUpdateErrInstall));
        assert_eq!(msg(UpdateError::MissingChecksum), localization::t(Key::SettingsUpdateErrMissingChecksum));
        assert_eq!(localize("update.err.network"), localization::t(Key::SettingsUpdateErrNetwork));
        assert_eq!(localize("update.err.translocated"), localization::t(Key::SettingsUpdateErrTranslocated));
        toasts_match_root_view();
    }

    fn release(v: &str) -> UpdateRelease {
        UpdateRelease {
            version: v.into(),
            notes: String::new(),
            download_url: "https://example.invalid/Sage.zip".into(),
            sha256: None,
            sha256_asset_url: None,
            size_bytes: 1,
            published_at: None,
            is_prerelease: false,
        }
    }

    fn toasts_match_root_view() {
        localization::set_language(AppLanguage::En);
        let ready = toast_for(&UpdaterPhase::ReadyToInstall(release("2.0.1"))).unwrap();
        assert_eq!(ready.text, "Update ready · Sage 2.0.1");
        assert_eq!((ready.icon, ready.success, ready.action_label, ready.route), ("✓", true, "Restart", ToastRoute::RestartUpdate));
        let avail = toast_for(&UpdaterPhase::Available(release("2.0.1"))).unwrap();
        assert_eq!(avail.text, "Update available · 2.0.1");
        assert_eq!((avail.icon, avail.success, avail.action_label, avail.route), ("↑", false, "Open", ToastRoute::OpenUpdates));
        localization::set_language(AppLanguage::Ru);
        assert_eq!(toast_for(&UpdaterPhase::ReadyToInstall(release("2.0.1"))).unwrap().text, "Обновление готово · Sage 2.0.1");
        localization::set_language(AppLanguage::En);
        for p in [UpdaterPhase::Idle, UpdaterPhase::Checking, UpdaterPhase::Installing, UpdaterPhase::Downloading(0.5)] {
            assert!(toast_for(&p).is_none());
        }
    }
}

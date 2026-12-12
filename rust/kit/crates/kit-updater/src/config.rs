//! Everything app-specific the updater needs, passed in by the app (ported from ember-updater, where
//! these were hard-coded Ember constants: `REPO`, `USER_AGENT`, `ember.update.*` keys, the
//! `ember-update-` temp prefix, the "Ember" notification title and the flavor bundle-id check).

use std::path::PathBuf;

use kit_platform::identity::AppIdentity;

/// UserDefaults keys the updater reads/writes. Every name is explicit so an app can keep its 1.x
/// key names (e.g. a key set with different spellings per field); [`UpdaterKeys::with_prefix`]
/// builds the conventional `<prefix>.update.*` layout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterKeys {
    /// Bool, missing = true (auto-download on).
    pub auto_update: String,
    /// Date (CFDate) of the last successful check — written with `set_date`.
    pub last_check: String,
    /// String: version of the staged update.
    pub pending_version: String,
    /// String: absolute path of the staged `.app`.
    pub pending_path: String,
    /// String: last version whose "What's new" was shown (or marked shown).
    pub last_announced: String,
    /// String: last version an "update available" notification was posted for.
    pub notified: String,
    /// Bool, read only (owned by the app's onboarding); missing = false.
    pub onboarded: String,
}

impl UpdaterKeys {
    /// `<p>.update.autoUpdate`, `<p>.update.lastCheck`, `<p>.update.pending.version`,
    /// `<p>.update.pending.path`, `<p>.update.lastAnnounced`, `<p>.update.notified`, `<p>.onboarded`.
    pub fn with_prefix(prefix: &str) -> Self {
        Self {
            auto_update: format!("{prefix}.update.autoUpdate"),
            last_check: format!("{prefix}.update.lastCheck"),
            pending_version: format!("{prefix}.update.pending.version"),
            pending_path: format!("{prefix}.update.pending.path"),
            last_announced: format!("{prefix}.update.lastAnnounced"),
            notified: format!("{prefix}.update.notified"),
            onboarded: format!("{prefix}.onboarded"),
        }
    }
}

/// Feed, staging, persistence and presentation settings of one app's updater.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdaterConfig {
    /// GitHub `owner/name`; the feed is `https://api.github.com/repos/<repo>/releases?per_page=20`.
    pub repo: String,
    /// `User-Agent` of every updater request (e.g. `"<App>-Updater"`).
    pub user_agent: String,
    pub keys: UpdaterKeys,
    /// Downloaded zips go to `$TMPDIR/<temp_prefix>-<UUID>.zip` (deleted after staging; swept per check).
    pub temp_prefix: String,
    /// Title of the "update available" notification.
    pub app_name: String,
    /// Post a system notification (once per version) when a silent check finds an update in
    /// manual mode. `false` → the app surfaces `UpdaterPhase::Available` itself.
    pub notify_available: bool,
    /// Unzip target; removed by the swap helper after the install.
    pub staging_dir: PathBuf,
    /// Install-destination guard: the running bundle's `CFBundleIdentifier` must equal this.
    pub bundle_id: String,
    /// Feed override: any GitHub-shaped `/releases` list URL (dev builds, tests). `None` → the
    /// GitHub feed of [`Self::repo`]. Notes URL = feed URL without query + `/tags/v<version>`.
    pub feed_url: Option<String>,
}

impl UpdaterConfig {
    /// Config derived from the app identity: `app_name`, `bundle_id`, `temp_prefix =
    /// "<identity.temp_prefix>-update"`, `staging_dir = <Application Support>/<dir_name>/PendingUpdate`
    /// (not created until staging), notifications on, GitHub feed.
    pub fn new(identity: &AppIdentity, repo: impl Into<String>, user_agent: impl Into<String>, keys: UpdaterKeys) -> Self {
        Self {
            repo: repo.into(),
            user_agent: user_agent.into(),
            keys,
            temp_prefix: format!("{}-update", identity.temp_prefix),
            app_name: identity.app_name.to_string(),
            notify_available: true,
            staging_dir: kit_platform::paths::app_support_of(identity).join("PendingUpdate"),
            bundle_id: identity.bundle_id.to_string(),
            feed_url: None,
        }
    }

    /// `https://api.github.com/repos/<repo>/releases?per_page=20`.
    pub fn github_feed_url(&self) -> String {
        format!("https://api.github.com/repos/{}/releases?per_page=20", self.repo)
    }

    /// The feed actually used: [`Self::feed_url`] or the GitHub feed.
    pub fn effective_feed_url(&self) -> String {
        self.feed_url.clone().unwrap_or_else(|| self.github_feed_url())
    }
}

/// Reads a feed-override env var (dev builds: the updater runs only when it is set). Blank → `None`.
pub fn feed_from_env(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_layout() {
        let k = UpdaterKeys::with_prefix("app");
        assert_eq!(k.auto_update, "app.update.autoUpdate");
        assert_eq!(k.last_check, "app.update.lastCheck");
        assert_eq!(k.pending_version, "app.update.pending.version");
        assert_eq!(k.pending_path, "app.update.pending.path");
        assert_eq!(k.last_announced, "app.update.lastAnnounced");
        assert_eq!(k.notified, "app.update.notified");
        assert_eq!(k.onboarded, "app.onboarded");
    }

    #[test]
    fn derived_from_identity() {
        let id = &kit_platform::identity::TEST_IDENTITY;
        let c = UpdaterConfig::new(id, "owner/app", "App-Updater", UpdaterKeys::with_prefix("app"));
        assert_eq!(c.temp_prefix, "kit-update");
        assert_eq!(c.app_name, id.app_name);
        assert_eq!(c.bundle_id, id.bundle_id);
        assert!(c.staging_dir.ends_with("Kit Tests/PendingUpdate"));
        assert!(c.notify_available);
        assert_eq!(c.effective_feed_url(), "https://api.github.com/repos/owner/app/releases?per_page=20");
        let c = UpdaterConfig { feed_url: Some("http://127.0.0.1:1/releases".into()), ..c };
        assert_eq!(c.effective_feed_url(), "http://127.0.0.1:1/releases");
    }

    #[test]
    fn feed_env_unset_is_none() {
        assert_eq!(feed_from_env("KIT_UPDATER_TEST_FEED_UNSET"), None);
    }
}

//! Git auto-sync policy (`RootView.swift:502-593`): when a sync may run, the periodic timer interval and
//! the on-change debounce. The driver (flush → save guard → sync on a worker → reconcile) is in
//! `AppModel` (`model/mod.rs`); this module is the pure decision logic.

use std::time::{Duration, Instant};

use sage_core::git::GitSyncFrequency;

/// Edit → push delay for `onChange` (`RootView.swift:588`).
pub const ON_CHANGE_DEBOUNCE: f64 = 2.5;
/// No on-change sync within this long after any sync (pull writes trip the watcher, never a new sync).
pub const COOLDOWN: Duration = Duration::from_secs(5);

/// Inputs of every decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// `sage.git.autosync`.
    pub autosync: bool,
    /// `sage.git.freq`.
    pub freq: GitSyncFrequency,
    /// `settings.gitRemote != nil` — a remote is connected, not just a local `.git`.
    pub connected: bool,
    /// Dev flavor «Sage RS»: git auto-sync forced off (ARCHITECTURE §4).
    pub forced_off: bool,
}

impl Policy {
    /// `runAutoSync` guard (minus in-flight).
    pub fn may_auto_sync(&self) -> bool {
        !self.forced_off && self.autosync && self.freq.is_automatic() && self.connected
    }

    /// `startGitAutoSync`: period of the repeating timer (5 min / hourly), or none.
    pub fn timer_interval(&self) -> Option<f64> {
        if self.forced_off || !self.autosync || !self.connected {
            return None;
        }
        self.freq.auto_interval_seconds()
    }

    /// `scheduleOnChangeSync` guard (minus in-flight).
    pub fn syncs_on_change(&self) -> bool {
        !self.forced_off && self.autosync && self.freq.syncs_on_change() && self.connected
    }
}

/// The debounced on-change sync fires only outside the cooldown of the last sync.
pub fn outside_cooldown(last_sync: Option<Instant>, now: Instant) -> bool {
    last_sync.is_none_or(|t| now.duration_since(t) > COOLDOWN)
}

/// `refreshGitBinding`: the vault's `origin` counts as connected only when it is a real URL.
pub fn remote_binding(remote: Option<&str>) -> Option<String> {
    remote.map(str::trim).filter(|r| !r.is_empty() && *r != "—").map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(autosync: bool, freq: GitSyncFrequency, connected: bool) -> Policy {
        Policy { autosync, freq, connected, forced_off: false }
    }

    #[test]
    fn auto_sync_needs_autosync_remote_and_automatic_frequency() {
        assert!(p(true, GitSyncFrequency::OnChange, true).may_auto_sync());
        assert!(p(true, GitSyncFrequency::Hourly, true).may_auto_sync());
        assert!(!p(true, GitSyncFrequency::Manual, true).may_auto_sync());
        assert!(!p(false, GitSyncFrequency::Hourly, true).may_auto_sync());
        assert!(!p(true, GitSyncFrequency::Hourly, false).may_auto_sync());
        let dev = Policy { forced_off: true, ..p(true, GitSyncFrequency::Hourly, true) };
        assert!(!dev.may_auto_sync() && dev.timer_interval().is_none() && !dev.syncs_on_change());
    }

    #[test]
    fn timer_and_on_change() {
        assert_eq!(p(true, GitSyncFrequency::Every5Min, true).timer_interval(), Some(300.0));
        assert_eq!(p(true, GitSyncFrequency::Hourly, true).timer_interval(), Some(3600.0));
        assert_eq!(p(true, GitSyncFrequency::OnChange, true).timer_interval(), None);
        assert!(p(true, GitSyncFrequency::OnChange, true).syncs_on_change());
        assert!(!p(true, GitSyncFrequency::Every5Min, true).syncs_on_change());
    }

    #[test]
    fn cooldown_and_binding() {
        let now = Instant::now();
        assert!(outside_cooldown(None, now));
        assert!(!outside_cooldown(Some(now), now + Duration::from_secs(3)));
        assert!(outside_cooldown(Some(now), now + Duration::from_secs(6)));
        assert_eq!(remote_binding(Some("https://github.com/a/b.git")).as_deref(), Some("https://github.com/a/b.git"));
        assert_eq!(remote_binding(Some("—")), None);
        assert_eq!(remote_binding(Some("")), None);
        assert_eq!(remote_binding(None), None);
    }
}

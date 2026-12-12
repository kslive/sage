//! Git domain types (`CoreKit/Sources/Domain/GitModels.swift`). The service itself is `sage_vault::git`.

use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// Auto-sync frequency (`sage.git.freq`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum GitSyncFrequency {
    #[default]
    OnChange,
    Every5Min,
    Hourly,
    Manual,
}

impl GitSyncFrequency {
    pub const ALL: [GitSyncFrequency; 4] = [
        GitSyncFrequency::OnChange,
        GitSyncFrequency::Every5Min,
        GitSyncFrequency::Hourly,
        GitSyncFrequency::Manual,
    ];

    /// Stored value (`rawValue`).
    pub fn raw(self) -> &'static str {
        match self {
            GitSyncFrequency::OnChange => "onChange",
            GitSyncFrequency::Every5Min => "every5min",
            GitSyncFrequency::Hourly => "hourly",
            GitSyncFrequency::Manual => "manual",
        }
    }

    pub fn from_raw(raw: &str) -> Option<GitSyncFrequency> {
        GitSyncFrequency::ALL.into_iter().find(|f| f.raw() == raw)
    }

    /// Period of the auto-sync timer in seconds; `None` = no timer (`onChange` syncs on the edit
    /// debounce, `manual` only by the button). `autoIntervalSeconds`.
    pub fn auto_interval_seconds(self) -> Option<f64> {
        match self {
            GitSyncFrequency::Every5Min => Some(300.0),
            GitSyncFrequency::Hourly => Some(3600.0),
            GitSyncFrequency::OnChange | GitSyncFrequency::Manual => None,
        }
    }

    /// Syncs after local edits (debounced). `syncsOnChange`.
    pub fn syncs_on_change(self) -> bool {
        self == GitSyncFrequency::OnChange
    }

    /// Any automatic trigger at all. `isAutomatic`.
    pub fn is_automatic(self) -> bool {
        self != GitSyncFrequency::Manual
    }
}

/// Connected repository (`GitRepoInfo`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRepoInfo {
    pub remote_url: String,
    pub branch: String,
    pub last_sync: Option<SystemTime>,
    pub is_clean: bool,
}

/// One commit of «Последние коммиты» / the `git_log` tool. 1.1.0 had `{id, shortHash, message, date}`;
/// 2.0 keeps the full hash and author for the tool layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommit {
    /// Full hash (1.1.0 `id`).
    pub hash: String,
    pub short_hash: String,
    /// Subject line (1.1.0 `message`).
    pub subject: String,
    pub author: String,
    pub date: SystemTime,
}

/// Result of a sync — semantic codes localized by the UI (`localization::git_sync_toast`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitSyncOutcome {
    Synced {
        pushed: i64,
    },
    Conflict {
        file: String,
    },
    UpToDate,
    NoRepo,
    UnrelatedHistories,
    /// Raw git stderr ("" = no detail; the UI shows the localized generic error).
    Failed {
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frequency_semantics() {
        assert_eq!(
            GitSyncFrequency::Every5Min.auto_interval_seconds(),
            Some(300.0)
        );
        assert_eq!(
            GitSyncFrequency::Hourly.auto_interval_seconds(),
            Some(3600.0)
        );
        assert_eq!(GitSyncFrequency::OnChange.auto_interval_seconds(), None);
        assert!(
            GitSyncFrequency::OnChange.syncs_on_change()
                && !GitSyncFrequency::Hourly.syncs_on_change()
        );
        assert!(
            !GitSyncFrequency::Manual.is_automatic() && GitSyncFrequency::Hourly.is_automatic()
        );
        for f in GitSyncFrequency::ALL {
            assert_eq!(GitSyncFrequency::from_raw(f.raw()), Some(f));
        }
        assert_eq!(GitSyncFrequency::from_raw("weekly"), None);
    }
}

//! Vault events and subscriptions. Callbacks run on a vault worker (or the thread that performed an own
//! operation) — never assume the main thread; hop with `kit_platform::main_thread::run_on_main`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::RelPath;
use crate::git::GitEvent;

#[derive(Clone, Debug, PartialEq)]
pub enum VaultEvent {
    /// A new snapshot is live. `changed` lists the paths that caused it (own ops: the touched paths;
    /// watcher: the reported paths; `[root]` = full rescan / initial build).
    TreeChanged { generation: u64, changed: Vec<RelPath> },
    /// A note changed on disk by someone else (Finder, git pull, sync clients) — never for Sage's own writes.
    NoteChangedOnDisk(RelPath),
    /// The vault folder disappeared (deleted, renamed, volume unmounted).
    RootMissing,
    Git(GitEvent),
}

pub type Listener = Arc<dyn Fn(&VaultEvent) + Send + Sync>;

#[derive(Default)]
pub(crate) struct Subscribers {
    next: AtomicU64,
    list: Mutex<Vec<(u64, Listener)>>,
}

impl Subscribers {
    pub(crate) fn add(self: &Arc<Self>, f: Listener) -> Subscription {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        self.list.lock().unwrap_or_else(|e| e.into_inner()).push((id, f));
        Subscription { id, owner: Arc::downgrade(self) }
    }

    pub(crate) fn emit(&self, e: &VaultEvent) {
        // Snapshot the list so a callback may (un)subscribe without deadlocking.
        let listeners: Vec<Listener> =
            self.list.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, f)| f.clone()).collect();
        for f in listeners {
            f(e);
        }
    }

    fn remove(&self, id: u64) {
        self.list.lock().unwrap_or_else(|e| e.into_inner()).retain(|(i, _)| *i != id);
    }
}

/// Dropping it unsubscribes.
#[must_use = "dropping a Subscription unsubscribes immediately"]
pub struct Subscription {
    id: u64,
    owner: Weak<Subscribers>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(s) = self.owner.upgrade() {
            s.remove(self.id);
        }
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Subscription({})", self.id)
    }
}

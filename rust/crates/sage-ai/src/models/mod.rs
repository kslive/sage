//! Local LLM catalog and downloads (ARCHITECTURE §6.11, owner SageEngines): [`catalog`] (pinned specs +
//! file manifests) and [`ModelsService`] (install state, honest in-flight download progress, cancel,
//! resume, verification, delete).

pub mod catalog;
mod manifests;
mod service;

use std::sync::{Arc, Mutex};

use crate::Subscription;

pub use catalog::{Arch, ModelFile, ModelGroup, ModelSpec};
pub use service::{ModelCallback, ModelError, ModelState, ModelsConfig, ModelsService};

type Callback<T> = Arc<dyn Fn(&T) + Send + Sync>;
/// `(next id, [(id, callback)])`.
type Slots<T> = (u64, Vec<(u64, Callback<T>)>);

/// Subscriber list shared by [`ModelsService`] and [`crate::engine::EngineStore`].
pub(crate) struct Subscribers<T: ?Sized> {
    next: Mutex<Slots<T>>,
}

impl<T: ?Sized> Subscribers<T> {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Subscribers { next: Mutex::new((1, Vec::new())) })
    }

    pub(crate) fn add(self: &Arc<Self>, f: Callback<T>) -> Subscription
    where
        T: 'static,
    {
        let id = {
            let mut g = self.next.lock().unwrap_or_else(|e| e.into_inner());
            let id = g.0;
            g.0 += 1;
            g.1.push((id, f));
            id
        };
        let weak = Arc::downgrade(self);
        Subscription::new(move || {
            if let Some(s) = weak.upgrade() {
                s.next.lock().unwrap_or_else(|e| e.into_inner()).1.retain(|(i, _)| *i != id);
            }
        })
    }

    /// Calls every subscriber (outside the lock, so a callback may subscribe/unsubscribe).
    pub(crate) fn emit(&self, v: &T) {
        let fs: Vec<Callback<T>> =
            self.next.lock().unwrap_or_else(|e| e.into_inner()).1.iter().map(|(_, f)| f.clone()).collect();
        for f in fs {
            f(v);
        }
    }
}

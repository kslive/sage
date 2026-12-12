//! The palette's background thread: recents and queries run here against the in-memory index and
//! the tree snapshot (never on main); only the newest request of each kind is served, and a newer
//! query cancels the one in flight. Results go back through `deliver` (the model hops to main).

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use chrono::Local;
use kit_platform::http::CancelToken;
use sage_vault::Vault;
use sage_vault::search::SearchIndex;

use super::rank::{self, NameCache, PaletteRow};
use super::labels::{PageCache, Prepared, Style};

/// How long a request waits for a still-building index before running on what it has.
const INDEX_WAIT: Duration = Duration::from_secs(30);

pub(crate) enum Job {
    Dismiss,
    Recents { generation: u64, stored: Vec<String>, style: Option<Style> },
    Query { generation: u64, text: String, style: Option<Style>, cancel: CancelToken },
}

pub(crate) enum Output {
    Recents { generation: u64, rows: Vec<PaletteRow>, prepared: Option<Prepared> },
    Results { generation: u64, rows: Vec<PaletteRow>, prepared: Option<Prepared> },
}

pub(crate) type Deliver = Arc<dyn Fn(Output) + Send + Sync>;

/// Dropping the worker closes its channel; the thread finishes its current job and exits.
pub(crate) struct Worker {
    tx: Sender<Job>,
}

impl Worker {
    pub(crate) fn spawn(index: SearchIndex, vault: Vault, deliver: Deliver) -> Worker {
        let (tx, rx) = channel::<Job>();
        std::thread::Builder::new()
            .name("sage-search-palette".into())
            .spawn(move || run(rx, index, vault, deliver))
            .expect("spawn search palette worker");
        Worker { tx }
    }

    pub(crate) fn send(&self, job: Job) {
        // The thread only exits after the sender is dropped, so this cannot fail while `self` lives.
        let _ = self.tx.send(job);
    }
}

fn run(rx: Receiver<Job>, index: SearchIndex, vault: Vault, deliver: Deliver) {
    let mut names = NameCache::default();
    let mut labels = PageCache::default();
    while let Ok(first) = rx.recv() {
        // Coalesce: keep only the newest recents and the newest query of everything queued.
        let (mut recents, mut query) = (None, None);
        for job in std::iter::once(first).chain(rx.try_iter()) {
            match job {
                Job::Dismiss => {
                    labels = PageCache::default();
                    recents = None;
                    query = None;
                }
                Job::Recents { generation, stored, style } => recents = Some((generation, stored, style)),
                Job::Query { generation, text, cancel, style } => query = Some((generation, text, cancel, style)),
            }
        }
        if let Some((generation, stored, style)) = recents {
            index.wait_ready(INDEX_WAIT);
            let rows = rank::recents(&index, &stored);
            let prepared = objc2::rc::autoreleasepool(|_| labels.build(&rows, style, None));
            deliver(Output::Recents { generation, rows, prepared });
        }
        if let Some((generation, text, cancel, style)) = query {
            if cancel.is_cancelled() {
                continue;
            }
            index.wait_ready(INDEX_WAIT);
            names.sync(&vault.snapshot());
            let rows = rank::compose(&index, &names, &text, Local::now().fixed_offset(), &cancel);
            let prepared = objc2::rc::autoreleasepool(|_| labels.build(&rows, style, Some(&cancel)));
            if !cancel.is_cancelled() {
                deliver(Output::Results { generation, rows, prepared });
            }
        }
    }
}

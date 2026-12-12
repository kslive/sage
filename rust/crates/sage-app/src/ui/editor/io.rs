//! Threading for the editor: one serial I/O worker (reads and debounced writes in submission order),
//! main-thread hops, main-thread timers — behind [`Sched`] so the session's switch/save races are
//! unit-tested deterministically ([`ManualSched`], tests only). The note store is behind
//! [`NoteStore`] (the real one is `sage_vault::Vault`).

use std::any::Any;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, LazyLock, Mutex};

use sage_vault::{NoteText, RelPath, Vault, VaultError};

type Job = Box<dyn FnOnce() + Send>;

/// A Send-able way back to the main thread (FIFO), handed to worker jobs.
pub type MainSender = Arc<dyn Fn(Job) + Send + Sync>;

/// Scheduling seams of the editor (real: [`AppSched`]).
pub trait Sched {
    /// Runs `job` on the editor's serial I/O worker.
    fn spawn(&self, job: Job);
    /// How worker jobs hop back to the main thread.
    fn main_sender(&self) -> MainSender;
    /// Main-thread one-shot timer; dropping the handle cancels it.
    fn after(&self, secs: f64, f: Box<dyn Fn()>) -> Box<dyn Any>;
}

/// The app scheduler: `sage-editor-io` worker thread, GCD main queue, `kit_ui::Timer`.
pub struct AppSched;

/// The serial `sage-editor-io` worker (started on first use).
static WORKER: LazyLock<Mutex<Sender<Job>>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel::<Job>();
    std::thread::Builder::new()
        .name("sage-editor-io".into())
        .spawn(move || {
            for job in rx {
                job();
            }
        })
        .expect("spawn sage-editor-io");
    Mutex::new(tx)
});

impl Sched for AppSched {
    fn spawn(&self, job: Job) {
        let _ = WORKER.lock().unwrap_or_else(|e| e.into_inner()).send(job);
    }
    fn main_sender(&self) -> MainSender {
        Arc::new(kit_platform::main_thread::run_on_main)
    }
    fn after(&self, secs: f64, f: Box<dyn Fn()>) -> Box<dyn Any> {
        Box::new(kit_ui::prelude::Timer::once(secs, f))
    }
}

/// Outcome of the synchronous main-thread write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlushOutcome {
    Written,
    /// The file no longer exists (renamed/moved/deleted under the editor) — nothing written.
    Missing,
    Failed,
}

/// Disk access of the editor. Everything except [`NoteStore::flush_write`] runs on the worker.
pub trait NoteStore: Send + Sync + 'static {
    fn read(&self, p: &RelPath) -> Result<NoteText, VaultError>;
    fn exists(&self, p: &RelPath) -> bool;
    /// Atomic write of an existing note (debounced save).
    fn write(&self, p: &RelPath, text: &str) -> Result<(), VaultError>;
    /// Main thread, synchronous (switch / quit / rename / git sync): writes only an existing file.
    fn flush_write(&self, p: &RelPath, text: &str) -> FlushOutcome;
    /// `<note dir>/assets/image-<unix>[-n].<ext>`; returns the vault-relative path.
    fn save_asset(&self, note: &RelPath, bytes: &[u8], ext: &str) -> Result<RelPath, VaultError>;
    fn root(&self) -> PathBuf;
}

impl NoteStore for Vault {
    fn read(&self, p: &RelPath) -> Result<NoteText, VaultError> {
        Vault::read(self, p)
    }
    fn exists(&self, p: &RelPath) -> bool {
        self.abs(p).map(|a| a.is_file()).unwrap_or(false)
    }
    fn write(&self, p: &RelPath, text: &str) -> Result<(), VaultError> {
        self.write_atomic(p, text, None).map(|_| ())
    }
    fn flush_write(&self, p: &RelPath, text: &str) -> FlushOutcome {
        // `abs` + one stat: the only main-thread file access besides the write itself (ARCH §5).
        if !self.abs(p).map(|a| a.is_file()).unwrap_or(false) {
            return FlushOutcome::Missing;
        }
        match Vault::flush_write(self, p, text, None) {
            Ok(_) => FlushOutcome::Written,
            Err(VaultError::NotFound(_)) => FlushOutcome::Missing,
            Err(e) => {
                kit_platform::log::Logger::new("editor").error(&format!("flush save failed: {e}"));
                FlushOutcome::Failed
            }
        }
    }
    fn save_asset(&self, note: &RelPath, bytes: &[u8], ext: &str) -> Result<RelPath, VaultError> {
        Vault::save_asset(self, note, bytes, ext)
    }
    fn root(&self) -> PathBuf {
        Vault::root(self).to_path_buf()
    }
}

#[cfg(test)]
pub(crate) use manual::ManualSched;

#[cfg(test)]
mod manual {
    use std::any::Any;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use super::{Job, MainSender, Sched};

    struct VirtualTimer {
        due: f64,
        f: Box<dyn Fn()>,
        cancelled: Rc<Cell<bool>>,
    }

    struct Cancel(Rc<Cell<bool>>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    /// Deterministic scheduler: worker jobs and main hops queue until the test runs them; timers
    /// use a virtual clock.
    #[derive(Default)]
    pub(crate) struct ManualSched {
        jobs: Mutex<VecDeque<Job>>,
        main: Arc<Mutex<VecDeque<Job>>>,
        timers: RefCell<Vec<VirtualTimer>>,
        now: Cell<f64>,
    }

    impl ManualSched {
        pub fn new() -> Rc<ManualSched> {
            Rc::new(ManualSched::default())
        }
        /// Runs queued worker jobs (FIFO), including jobs they enqueue.
        pub fn run_jobs(&self) {
            loop {
                let job = self.jobs.lock().unwrap().pop_front();
                match job {
                    Some(j) => j(),
                    None => break,
                }
            }
        }
        pub fn run_main(&self) {
            loop {
                let f = self.main.lock().unwrap().pop_front();
                match f {
                    Some(f) => f(),
                    None => break,
                }
            }
        }
        /// Workers, then main hops, until both queues are empty.
        pub fn settle(&self) {
            while !self.jobs.lock().unwrap().is_empty() || !self.main.lock().unwrap().is_empty() {
                self.run_jobs();
                self.run_main();
            }
        }
        pub fn pending_jobs(&self) -> usize {
            self.jobs.lock().unwrap().len()
        }
        /// Advances the virtual clock, firing due timers in order.
        pub fn advance(&self, secs: f64) {
            let target = self.now.get() + secs;
            loop {
                let next = {
                    let mut ts = self.timers.borrow_mut();
                    ts.retain(|t| !t.cancelled.get());
                    let i = ts.iter().enumerate().filter(|(_, t)| t.due <= target).min_by(|a, b| a.1.due.total_cmp(&b.1.due)).map(|(i, _)| i);
                    i.map(|i| ts.remove(i))
                };
                match next {
                    Some(t) => {
                        self.now.set(t.due);
                        if !t.cancelled.get() {
                            (t.f)();
                        }
                    }
                    None => break,
                }
            }
            self.now.set(target);
        }
    }

    impl Sched for ManualSched {
        fn spawn(&self, job: Job) {
            self.jobs.lock().unwrap().push_back(job);
        }
        fn main_sender(&self) -> MainSender {
            let q = self.main.clone();
            Arc::new(move |f| q.lock().unwrap().push_back(f))
        }
        fn after(&self, secs: f64, f: Box<dyn Fn()>) -> Box<dyn Any> {
            let cancelled = Rc::new(Cell::new(false));
            self.timers.borrow_mut().push(VirtualTimer { due: self.now.get() + secs, f, cancelled: cancelled.clone() });
            Box::new(Cancel(cancelled))
        }
    }
}

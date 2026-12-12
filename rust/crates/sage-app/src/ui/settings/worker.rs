//! Worker → main hand-off for view code: run blocking work (git, SMAppService XPC, …) on a thread and
//! deliver the result to a main-thread closure that may hold `Rc` UI state (`State<T>`), which a
//! `Send` closure cannot.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

type Pending = Box<dyn FnOnce(Box<dyn Any + Send>)>;

thread_local! {
    static PENDING: RefCell<HashMap<u64, Pending>> = RefCell::new(HashMap::new());
}

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Runs `work` on a named worker thread, then `done(result)` on the main thread (main run loop).
/// Must be called on the main thread.
pub fn spawn_then<T: Send + 'static>(name: &str, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    PENDING.with(|p| {
        p.borrow_mut().insert(
            id,
            Box::new(move |any: Box<dyn Any + Send>| {
                if let Ok(v) = any.downcast::<T>() {
                    done(*v);
                }
            }),
        )
    });
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let result: Box<dyn Any + Send> = Box::new(work());
            kit_platform::main_thread::run_on_main(move || {
                if let Some(cb) = PENDING.with(|p| p.borrow_mut().remove(&id)) {
                    cb(result);
                }
            });
        })
        .expect("spawn settings worker");
}

thread_local! {
    static CALLBACKS: RefCell<HashMap<u64, Box<dyn Any>>> = RefCell::new(HashMap::new());
}

/// Wraps a main-thread callback (may hold `Rc` state) into a `Send` one for APIs that hop to the main
/// thread themselves (e.g. `AppModel::sync_git(done)`). Create and call it on the main thread (a call
/// on another thread is ignored). A wrapper dropped without being called keeps its closure alive
/// until the process exits.
pub fn main_only<A: ?Sized + 'static>(f: impl FnOnce(&A) + 'static) -> Box<dyn FnOnce(&A) + Send> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let boxed: Box<dyn FnOnce(&A)> = Box::new(f);
    CALLBACKS.with(|c| c.borrow_mut().insert(id, Box::new(boxed)));
    Box::new(move |a: &A| {
        if !kit_platform::main_thread::is_main_thread() {
            return;
        }
        let cb = CALLBACKS.with(|c| c.borrow_mut().remove(&id));
        if let Some(cb) = cb
            && let Ok(f) = cb.downcast::<Box<dyn FnOnce(&A)>>()
        {
            f(a);
        }
    })
}

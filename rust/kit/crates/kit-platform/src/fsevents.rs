//! Recursive directory watcher on FSEvents (the Sage vault watcher, VaultWatcher.swift:15-33).
//!
//! Flags `UseCFTypes | FileEvents | IgnoreSelf | NoDefer`, events since "now", the given latency
//! (Sage: 0.5 s — FSEvents coalesces within it). Unlike Swift (main queue) the stream runs on a
//! private serial dispatch queue; the handler gets each batch there and hops to main itself.
//! `IgnoreSelf` drops events caused by this process (own saves); child processes (git) are reported.
//! Dropping the [`Watcher`] stops and invalidates the stream and drains the queue before the handler
//! is freed (never drop it from inside its own handler).

use std::ffi::{CStr, c_char, c_void};
use std::io;
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Duration;

use dispatch2::{DispatchQueue, DispatchRetained};

type CFIndex = isize;
type CFRef = *const c_void;
type FSEventStreamRef = *mut c_void;

#[repr(C)]
struct FSEventStreamContext {
    version: CFIndex,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

type Callback = extern "C" fn(FSEventStreamRef, *mut c_void, usize, *mut c_void, *const u32, *const u64);

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const SINCE_NOW: u64 = u64::MAX;

const CREATE_USE_CF_TYPES: u32 = 0x01;
const CREATE_NO_DEFER: u32 = 0x02;
const CREATE_IGNORE_SELF: u32 = 0x08;
const CREATE_FILE_EVENTS: u32 = 0x10;

const EV_MUST_SCAN_SUBDIRS: u32 = 0x01;
const EV_USER_DROPPED: u32 = 0x02;
const EV_KERNEL_DROPPED: u32 = 0x04;
const EV_HISTORY_DONE: u32 = 0x10;
const EV_ROOT_CHANGED: u32 = 0x20;
const EV_CREATED: u32 = 0x100;
const EV_REMOVED: u32 = 0x200;
const EV_INODE_META_MOD: u32 = 0x400;
const EV_RENAMED: u32 = 0x800;
const EV_MODIFIED: u32 = 0x1000;
const EV_IS_DIR: u32 = 0x2_0000;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFStringCreateWithBytes(alloc: CFRef, bytes: *const u8, len: CFIndex, enc: u32, ext: u8) -> CFRef;
    fn CFArrayCreate(alloc: CFRef, values: *const CFRef, n: CFIndex, cb: *const c_void) -> CFRef;
    fn CFArrayGetValueAtIndex(arr: CFRef, i: CFIndex) -> CFRef;
    fn CFStringGetLength(s: CFRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(len: CFIndex, enc: u32) -> CFIndex;
    fn CFStringGetCString(s: CFRef, buf: *mut c_char, size: CFIndex, enc: u32) -> u8;
    fn CFRelease(cf: CFRef);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        alloc: CFRef,
        cb: Callback,
        ctx: *mut FSEventStreamContext,
        paths: CFRef,
        since: u64,
        latency: f64,
        flags: u32,
    ) -> FSEventStreamRef;
    fn FSEventStreamSetDispatchQueue(s: FSEventStreamRef, q: *mut c_void);
    fn FSEventStreamStart(s: FSEventStreamRef) -> u8;
    fn FSEventStreamStop(s: FSEventStreamRef);
    fn FSEventStreamInvalidate(s: FSEventStreamRef);
    fn FSEventStreamRelease(s: FSEventStreamRef);
}

/// What happened to one path (several bits may be set: FSEvents coalesces within the latency).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FsFlags {
    pub created: bool,
    pub removed: bool,
    pub renamed: bool,
    /// Content or inode metadata changed.
    pub modified: bool,
    pub is_dir: bool,
    /// Events were coalesced/dropped or the watched root changed: rescan everything under `path`.
    pub must_scan_subdirs: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsEvent {
    pub path: PathBuf,
    pub flags: FsFlags,
}

impl FsFlags {
    fn from_raw(f: u32) -> FsFlags {
        FsFlags {
            created: f & EV_CREATED != 0,
            removed: f & EV_REMOVED != 0,
            renamed: f & EV_RENAMED != 0,
            modified: f & (EV_MODIFIED | EV_INODE_META_MOD) != 0,
            is_dir: f & EV_IS_DIR != 0,
            must_scan_subdirs: f & (EV_MUST_SCAN_SUBDIRS | EV_USER_DROPPED | EV_KERNEL_DROPPED | EV_ROOT_CHANGED) != 0,
        }
    }
}

type Handler = Box<dyn Fn(Vec<FsEvent>) + Send + 'static>;

pub struct Watcher {
    stream: FSEventStreamRef,
    queue: DispatchRetained<DispatchQueue>,
    handler: *mut Handler,
}

// SAFETY: the stream is only started/stopped through FSEvents' thread-safe API; the handler box is
// only touched by callbacks on `queue` and freed after the queue drained.
unsafe impl Send for Watcher {}
unsafe impl Sync for Watcher {}

unsafe fn cfstring_to_path(s: CFRef) -> Option<PathBuf> {
    // SAFETY (caller): `s` is a live CFString.
    unsafe {
        let len = CFStringGetLength(s);
        let cap = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
        let mut buf = vec![0 as c_char; cap.max(1) as usize];
        if CFStringGetCString(s, buf.as_mut_ptr(), cap, K_CF_STRING_ENCODING_UTF8) == 0 {
            return None;
        }
        Some(PathBuf::from(CStr::from_ptr(buf.as_ptr()).to_str().ok()?))
    }
}

extern "C" fn callback(_s: FSEventStreamRef, info: *mut c_void, n: usize, paths: *mut c_void, flags: *const u32, _ids: *const u64) {
    let _ = std::panic::catch_unwind(|| {
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            // SAFETY: FSEvents passes `n` flags and (UseCFTypes) a CFArray of `n` CFStrings.
            let (f, path) = unsafe { (*flags.add(i), cfstring_to_path(CFArrayGetValueAtIndex(paths as CFRef, i as CFIndex))) };
            if f & EV_HISTORY_DONE != 0 {
                continue;
            }
            if let Some(path) = path {
                out.push(FsEvent { path, flags: FsFlags::from_raw(f) });
            }
        }
        if !out.is_empty() {
            // SAFETY: `info` is the Box<Handler> owned by the Watcher, alive until the queue drained.
            let h = unsafe { &*(info as *const Handler) };
            h(out);
        }
    });
}

impl Watcher {
    /// Watches `root` recursively; `handler` receives coalesced batches on a private queue.
    pub fn start(root: &Path, latency: Duration, handler: impl Fn(Vec<FsEvent>) + Send + 'static) -> io::Result<Watcher> {
        let root_str = root.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 path"))?;
        let handler: *mut Handler = Box::into_raw(Box::new(Box::new(handler)));
        let mut ctx = FSEventStreamContext {
            version: 0,
            info: handler.cast(),
            retain: ptr::null(),
            release: ptr::null(),
            copy_description: ptr::null(),
        };
        // SAFETY: plain CF/FSEvents calls with valid arguments; CF objects released after use.
        let stream = unsafe {
            let s = CFStringCreateWithBytes(ptr::null(), root_str.as_ptr(), root_str.len() as CFIndex, K_CF_STRING_ENCODING_UTF8, 0);
            let arr = CFArrayCreate(ptr::null(), &s, 1, &raw const kCFTypeArrayCallBacks);
            let stream = FSEventStreamCreate(
                ptr::null(),
                callback,
                &mut ctx,
                arr,
                SINCE_NOW,
                latency.as_secs_f64(),
                CREATE_USE_CF_TYPES | CREATE_FILE_EVENTS | CREATE_IGNORE_SELF | CREATE_NO_DEFER,
            );
            CFRelease(arr);
            CFRelease(s);
            stream
        };
        if stream.is_null() {
            // SAFETY: never handed to FSEvents.
            drop(unsafe { Box::from_raw(handler) });
            return Err(io::Error::other("FSEventStreamCreate failed"));
        }
        let queue = DispatchQueue::new("kit.fsevents", None);
        // SAFETY: valid stream and queue; the stream retains the queue.
        let started = unsafe {
            FSEventStreamSetDispatchQueue(stream, DispatchRetained::as_ptr(&queue).as_ptr().cast());
            FSEventStreamStart(stream) != 0
        };
        let w = Watcher { stream, queue, handler };
        if !started {
            return Err(io::Error::other("FSEventStreamStart failed"));
        }
        Ok(w)
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: stream created by `start`; after invalidation no new callbacks are scheduled, and the
        // empty sync block waits for one that may be running before the handler is freed.
        unsafe {
            FSEventStreamStop(self.stream);
            FSEventStreamInvalidate(self.stream);
            FSEventStreamRelease(self.stream);
        }
        self.queue.exec_sync(|| {});
        // SAFETY: created by Box::into_raw in `start`, no callback can reach it any more.
        drop(unsafe { Box::from_raw(self.handler) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::Instant;

    /// Unique temp dir, removed on drop (kit has no tempfile dependency).
    struct TmpDir(PathBuf);
    impl TmpDir {
        fn new() -> TmpDir {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("kit-fsevents-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&p).unwrap();
            TmpDir(std::fs::canonicalize(&p).unwrap())
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// External writer (another process: IgnoreSelf drops this process's own events).
    fn sh(cmd: &str) {
        assert!(Command::new("/bin/sh").arg("-c").arg(cmd).status().unwrap().success(), "{cmd}");
    }

    fn collect(rx: &mpsc::Receiver<Vec<FsEvent>>, want: impl Fn(&[FsEvent]) -> bool, timeout: Duration) -> Vec<FsEvent> {
        let deadline = Instant::now() + timeout;
        let mut all = Vec::new();
        while Instant::now() < deadline {
            if let Ok(b) = rx.recv_timeout(Duration::from_millis(50)) {
                all.extend(b);
                if want(&all) {
                    break;
                }
            }
        }
        all
    }

    #[test]
    fn reports_create_rename_delete_nested_and_coalesces() {
        let dir = TmpDir::new();
        let root = dir.0.clone();
        let (tx, rx) = mpsc::channel();
        let w = Watcher::start(&root, Duration::from_millis(500), move |b| {
            let _ = tx.send(b);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let r = root.display();
        let t0 = Instant::now();
        sh(&format!("mkdir -p '{r}/A/B' && echo x > '{r}/A/B/n.md'"));
        let ev = collect(&rx, |e| e.iter().any(|e| e.path.ends_with("A/B/n.md") && e.flags.created), Duration::from_secs(3));
        assert!(ev.iter().any(|e| e.path == root.join("A/B/n.md") && e.flags.created && !e.flags.is_dir), "{ev:?}");
        assert!(ev.iter().any(|e| e.path == root.join("A/B") && e.flags.is_dir), "{ev:?}");
        assert!(t0.elapsed() < Duration::from_secs(1), "nested create reported after {:?}", t0.elapsed());

        sh(&format!("mv '{r}/A/B/n.md' '{r}/A/m.md'"));
        let ev = collect(&rx, |e| e.iter().filter(|e| e.flags.renamed).count() >= 2, Duration::from_secs(3));
        assert!(ev.iter().any(|e| e.path == root.join("A/B/n.md") && e.flags.renamed), "{ev:?}");
        assert!(ev.iter().any(|e| e.path == root.join("A/m.md") && e.flags.renamed), "{ev:?}");

        sh(&format!("rm '{r}/A/m.md'"));
        let ev = collect(&rx, |e| e.iter().any(|e| e.flags.removed), Duration::from_secs(3));
        assert!(ev.iter().any(|e| e.path == root.join("A/m.md") && e.flags.removed), "{ev:?}");

        // Coalescing: a burst of writes inside the 0.5 s latency arrives as one batch.
        while rx.recv_timeout(Duration::from_millis(700)).is_ok() {}
        sh(&format!("for i in 1 2 3 4 5 6 7 8; do echo $i >> '{r}/burst.md'; done"));
        let first = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(first.iter().any(|e| e.path == root.join("burst.md")), "{first:?}");
        assert!(rx.recv_timeout(Duration::from_millis(800)).is_err(), "burst split into several batches");
        drop(w);
    }

    #[test]
    fn ignores_own_process_writes() {
        let dir = TmpDir::new();
        let root = dir.0.clone();
        let (tx, rx) = mpsc::channel();
        let _w = Watcher::start(&root, Duration::from_millis(300), move |b| {
            let _ = tx.send(b);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(root.join("own.md"), "x").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(1200)).is_err(), "own write reported");
    }

    #[test]
    fn drop_stops_delivery() {
        let dir = TmpDir::new();
        let root = dir.0.clone();
        let (tx, rx) = mpsc::channel();
        let w = Watcher::start(&root, Duration::from_millis(100), move |b| {
            let _ = tx.send(b);
        })
        .unwrap();
        drop(w);
        sh(&format!("echo x > '{}/late.md'", root.display()));
        // The sender lives in the handler; dropping the watcher freed it → channel disconnected.
        assert!(matches!(rx.recv_timeout(Duration::from_millis(600)), Err(mpsc::RecvTimeoutError::Disconnected)));
    }
}

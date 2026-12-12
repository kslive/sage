//! File-backed blob store of the search index. Every note's packed terms and text ([`super::doc`])
//! are appended to one unlinked temp file mapped read-only (`MAP_SHARED`): clean file-backed pages
//! the kernel pages in on a query and may drop under pressure, never part of the app's
//! `phys_footprint` (the owner's 1 494 notes: the index went from 67 MB of heap to ~1 MB, queries
//! unchanged — `search_bench`). A blob that cannot be appended (no temp dir, disk full,
//! reservation used up) stays on the heap.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Address space reserved per store (virtual only: pages exist as far as the file is written).
const RESERVE: usize = 4 << 30;

pub(crate) struct Store {
    base: *const u8,
    reserve: usize,
    file: File,
    /// Bytes written (blobs are appended, never rewritten).
    end: Mutex<u64>,
    /// Bytes of blobs still referenced (end − live = garbage of replaced notes).
    live: AtomicU64,
}

// SAFETY: the mapping is read-only, published bytes (below `end`) are never rewritten, appends are
// serialized by `end`'s mutex.
unsafe impl Send for Store {}
unsafe impl Sync for Store {}

impl Store {
    /// A new store in the temp dir (the file is unlinked at once); `None` when that fails.
    pub(crate) fn create() -> Option<Arc<Store>> {
        Store::with_reserve(RESERVE)
    }

    fn with_reserve(reserve: usize) -> Option<Arc<Store>> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let name = format!("sage-search-{}-{}.blob", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).ok()?;
        let _ = std::fs::remove_file(&path);
        // SAFETY: a fresh read-only shared mapping of our own descriptor (pages past EOF are never
        // touched: readers only see published ranges); MAP_FAILED is checked.
        let base = unsafe { libc::mmap(std::ptr::null_mut(), reserve, libc::PROT_READ, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        if base == libc::MAP_FAILED {
            return None;
        }
        Some(Arc::new(Store { base: base as *const u8, reserve, file, end: Mutex::new(0), live: AtomicU64::new(0) }))
    }

    /// Appends `bytes` → their offset; `None` when the reservation is used up or the write fails.
    fn append(&self, bytes: &[u8]) -> Option<u64> {
        let mut end = self.end.lock().ok()?;
        let off = *end;
        if off as usize + bytes.len() > self.reserve {
            return None;
        }
        self.file.write_all_at(bytes, off).ok()?;
        *end += bytes.len() as u64;
        self.live.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        Some(off)
    }

    /// Bytes of referenced blobs.
    pub(crate) fn live(&self) -> u64 {
        self.live.load(Ordering::Relaxed)
    }

    /// Bytes of blobs no note references any more.
    pub(crate) fn garbage(&self) -> u64 {
        let end = *self.end.lock().unwrap_or_else(|p| p.into_inner());
        end.saturating_sub(self.live())
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // SAFETY: the mapping created in `with_reserve`; no blob outlives its store (they hold it).
        unsafe { libc::munmap(self.base as *mut libc::c_void, self.reserve) };
    }
}

/// Immutable bytes in a [`Store`] (or on the heap when the store refused them).
pub(crate) enum Blob {
    Mapped { store: Arc<Store>, off: u64, len: usize },
    Heap(Box<[u8]>),
}

impl Blob {
    pub(crate) fn new(bytes: &[u8], store: Option<&Arc<Store>>) -> Blob {
        if let Some(s) = store
            && !bytes.is_empty()
            && let Some(off) = s.append(bytes)
        {
            return Blob::Mapped { store: s.clone(), off, len: bytes.len() };
        }
        Blob::Heap(bytes.into())
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        match self {
            // SAFETY: `off..off + len` was written before this blob was created (happens-before via
            // the store mutex) and is never rewritten; the mapping lives as long as `store`.
            Blob::Mapped { store, off, len } => unsafe { std::slice::from_raw_parts(store.base.add(*off as usize), *len) },
            Blob::Heap(b) => b,
        }
    }

    /// The same bytes in `store` (compaction).
    pub(crate) fn moved_to(&self, store: &Arc<Store>) -> Blob {
        Blob::new(self.bytes(), Some(store))
    }
}

impl Drop for Blob {
    fn drop(&mut self) {
        if let Blob::Mapped { store, len, .. } = self {
            store.live.fetch_sub(*len as u64, Ordering::Relaxed);
        }
    }
}

impl std::fmt::Debug for Blob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Blob::Mapped { off, len, .. } => write!(f, "Mapped({off}+{len})"),
            Blob::Heap(b) => write!(f, "Heap({})", b.len()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appended_blobs_read_back_and_track_garbage() {
        let s = Store::create().expect("store");
        let a = Blob::new(b"alpha", Some(&s));
        let b = Blob::new("бета".as_bytes(), Some(&s));
        assert!(matches!(a, Blob::Mapped { .. }));
        assert_eq!(a.bytes(), b"alpha");
        assert_eq!(b.bytes(), "бета".as_bytes());
        // Later appends stay visible through the mapping made before them.
        let big: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let c = Blob::new(&big, Some(&s));
        assert_eq!(c.bytes(), &big[..]);
        assert_eq!(s.live(), 5 + 8 + 200_000);
        drop(b);
        assert_eq!((s.live(), s.garbage()), (200_005, 8));
        let fresh = Store::create().expect("store");
        let moved = c.moved_to(&fresh);
        drop(c);
        assert_eq!(moved.bytes(), &big[..]);
        assert_eq!(fresh.live(), 200_000);
    }

    #[test]
    fn full_store_falls_back_to_the_heap() {
        let s = Store::with_reserve(16).expect("store");
        let a = Blob::new(b"0123456789", Some(&s));
        let b = Blob::new(b"0123456789", Some(&s));
        assert!(matches!(a, Blob::Mapped { .. }));
        assert!(matches!(b, Blob::Heap(_)));
        assert_eq!(b.bytes(), b"0123456789");
        assert!(matches!(Blob::new(b"x", None), Blob::Heap(_)));
    }
}

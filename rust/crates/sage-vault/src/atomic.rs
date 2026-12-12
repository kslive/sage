//! Crash-safe writes: temp file in the target's folder (same volume) → `fsync` → `rename`.
//! A kill at any point leaves either the old or the new complete file; an interrupted temp file is a
//! hidden `.sage-tmp-<pid>-<n>` that the tree skips and the next tree build deletes once `<pid>` is gone.

use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const TMP_PREFIX: &str = ".sage-tmp-";

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_path(dir: &Path) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!("{TMP_PREFIX}{}-{n}", std::process::id()))
}

fn pid_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks existence/permission.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// A temp file left by a process that no longer runs (never one of ours that may be in flight).
pub(crate) fn is_stale_temp(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(TMP_PREFIX) else { return false };
    let Some(pid) = rest.split('-').next().and_then(|p| p.parse::<i32>().ok()) else { return false };
    pid as u32 != std::process::id() && pid > 0 && !pid_alive(pid)
}

/// Writes `bytes` to a fresh temp file next to `target`, synced; returns its path and metadata
/// (mtime survives the rename, so the metadata is the final file's).
fn write_temp(target: &Path, bytes: &[u8]) -> io::Result<(PathBuf, fs::Metadata)> {
    let dir = target.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent"))?;
    let tmp = temp_path(dir);
    let mode = fs::metadata(target).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o666);
    let result = (|| {
        let mut f: File = OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        f.metadata()
    })();
    match result {
        Ok(meta) => Ok((tmp, meta)),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Replace-or-create `target` atomically.
pub(crate) fn write_atomic(target: &Path, bytes: &[u8]) -> io::Result<fs::Metadata> {
    let (tmp, meta) = write_temp(target, bytes)?;
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(meta)
}

/// Create `target` atomically; fails with `AlreadyExists` instead of replacing (no TOCTOU window:
/// `renamex_np(RENAME_EXCL)`).
pub(crate) fn write_new(target: &Path, bytes: &[u8]) -> io::Result<fs::Metadata> {
    let (tmp, meta) = write_temp(target, bytes)?;
    let from = CString::new(tmp.as_os_str().as_bytes())?;
    let to = CString::new(target.as_os_str().as_bytes())?;
    // SAFETY: valid NUL-terminated paths.
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if rc != 0 {
        let e = io::Error::last_os_error();
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_new_refuses_existing_and_cleans_temp() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("a.md");
        write_new(&t, b"one").unwrap();
        let e = write_new(&t, b"two").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&t).unwrap(), b"one");
        let names: Vec<_> = fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn write_atomic_preserves_mode() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("a.md");
        fs::write(&t, "x").unwrap();
        fs::set_permissions(&t, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&t, b"y").unwrap();
        assert_eq!(fs::metadata(&t).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read(&t).unwrap(), b"y");
    }

    #[test]
    fn stale_temp_detection() {
        assert!(!is_stale_temp("note.md"));
        assert!(!is_stale_temp(&format!("{TMP_PREFIX}{}-3", std::process::id())));
        // pid 1 (launchd) is alive.
        assert!(!is_stale_temp(&format!("{TMP_PREFIX}1-0")));
        // A pid far above kern.maxproc never exists.
        assert!(is_stale_temp(&format!("{TMP_PREFIX}99999999-0")));
    }
}

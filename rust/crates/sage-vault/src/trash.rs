//! Delete = move to the Trash (VaultService.swift:124-126, `FileManager.trashItem`).

use std::io;
use std::path::{Path, PathBuf};

use objc2_foundation::{NSFileManager, NSString, NSURL};

/// Moves `abs` to the Trash; returns where it landed (for undo).
pub(crate) fn trash_item(abs: &Path) -> io::Result<PathBuf> {
    objc2::rc::autoreleasepool(|_| {
        let path = abs.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "non-UTF-8 path"))?;
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let fm = NSFileManager::defaultManager();
        let mut out = None;
        fm.trashItemAtURL_resultingItemURL_error(&url, Some(&mut out)).map_err(|e| {
            let code = e.code();
            // NSFileNoSuchFileError = 4.
            let kind = if code == 4 { io::ErrorKind::NotFound } else { io::ErrorKind::Other };
            io::Error::new(kind, e.localizedDescription().to_string())
        })?;
        Ok(out.and_then(|u| u.path()).map(|p| PathBuf::from(p.to_string())).unwrap_or_default())
    })
}

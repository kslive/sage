//! On-disk locations of the installed app identity (`identity::get().dir_name`). Only generic
//! roots live here; app-specific files (databases, model folders, exports) are derived by the app
//! or passed to the crate that needs them.

use std::path::PathBuf;

use objc2_foundation::{NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask};

use crate::identity::{self, AppIdentity};

fn user_dir(kind: NSSearchPathDirectory) -> PathBuf {
    let fm = NSFileManager::defaultManager();
    let url = fm
        .URLsForDirectory_inDomains(kind, NSSearchPathDomainMask::UserDomainMask)
        .firstObject()
        .unwrap_or_else(|| fm.temporaryDirectory());
    url.path().map(|p| PathBuf::from(p.to_string())).unwrap_or_else(std::env::temp_dir)
}

fn ensure(dir: PathBuf) -> PathBuf {
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// `~/Library/Application Support/<dir_name>`, created on access.
pub fn app_support() -> PathBuf {
    ensure(app_support_of(identity::get()))
}

/// `~/Library/Caches/<dir_name>` (not created on access).
pub fn caches() -> PathBuf {
    caches_of(identity::get())
}

/// `<app_support>/models` (not created on access).
pub fn models_root() -> PathBuf {
    app_support().join("models")
}

/// Staging directory of a downloaded OTA update (`UpdateEngine.stagingDir()`).
pub fn pending_update_dir() -> PathBuf {
    app_support().join("PendingUpdate")
}

/// `~/Documents`.
pub fn documents() -> PathBuf {
    user_dir(NSSearchPathDirectory::DocumentDirectory)
}

/// `~/Library/Application Support` itself.
pub fn app_support_base() -> PathBuf {
    user_dir(NSSearchPathDirectory::ApplicationSupportDirectory)
}

/// `~/Library/Caches` itself.
pub fn caches_base() -> PathBuf {
    user_dir(NSSearchPathDirectory::CachesDirectory)
}

/// Recursive byte size of everything under `dir` (download progress, `ModelPaths.dirSize`).
pub fn dir_size(dir: &std::path::Path) -> u64 {
    fn walk(p: &std::path::Path, total: &mut u64) {
        let Ok(rd) = std::fs::read_dir(p) else { return };
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                walk(&e.path(), total);
            } else {
                *total += md.len();
            }
        }
    }
    let mut total = 0;
    walk(dir, &mut total);
    total
}

/// `~/Library/Application Support/<id.dir_name>` for any identity — NOT created (read-only
/// access to another flavor's data, e.g. a dev import).
pub fn app_support_of(id: &AppIdentity) -> PathBuf {
    app_support_base().join(id.dir_name)
}

/// `~/Library/Caches/<id.dir_name>` for any identity (not created).
pub fn caches_of(id: &AppIdentity) -> PathBuf {
    caches_base().join(id.dir_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Removes the `Kit Tests` dir `app_support()` creates (only when the test created it and it
    /// is still empty), also when the test panics.
    struct RemoveIfCreated(Option<PathBuf>);
    impl Drop for RemoveIfCreated {
        fn drop(&mut self) {
            if let Some(d) = &self.0 {
                let _ = std::fs::remove_dir(d);
            }
        }
    }

    #[test]
    fn roots_follow_the_installed_identity() {
        let id = identity::install_for_tests();
        let base = app_support_base();
        let own = base.join(id.dir_name);
        let _cleanup = RemoveIfCreated((!own.exists()).then_some(own));
        assert!(base.ends_with("Library/Application Support"), "{}", base.display());
        assert_eq!(app_support(), base.join(id.dir_name));
        assert_eq!(caches(), caches_base().join(id.dir_name));
        assert_eq!(pending_update_dir(), base.join(id.dir_name).join("PendingUpdate"));
        assert_eq!(models_root(), base.join(id.dir_name).join("models"));
    }
}

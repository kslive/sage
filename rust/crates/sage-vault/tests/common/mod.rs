//! Shared helpers (port of SageTestSupport `TempVault`). Synthetic text only.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sage_vault::{RelPath, TrashPolicy, Vault, VaultOptions};

pub struct TempVault {
    _dir: tempfile::TempDir,
    _trash: tempfile::TempDir,
    pub root: PathBuf,
    pub trash: PathBuf,
}

impl TempVault {
    pub fn new() -> TempVault {
        let dir = tempfile::Builder::new().prefix("sage-vault-test").tempdir().unwrap();
        let trash = tempfile::Builder::new().prefix("sage-vault-trash").tempdir().unwrap();
        TempVault {
            root: fs::canonicalize(dir.path()).unwrap(),
            trash: fs::canonicalize(trash.path()).unwrap(),
            _dir: dir,
            _trash: trash,
        }
    }

    /// `TempVault.write` (default text "# note\n"), creating parent folders.
    pub fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        p
    }

    pub fn note(&self, rel: &str) -> PathBuf {
        self.write(rel, "# note\n")
    }

    pub fn folder(&self, rel: &str) -> PathBuf {
        let p = self.root.join(rel);
        fs::create_dir_all(&p).unwrap();
        p
    }

    /// Opened without a watcher, deletions into the private trash dir; initial build finished.
    pub fn open(&self) -> Vault {
        self.open_with(false)
    }

    pub fn open_with(&self, watch: bool) -> Vault {
        let v = Vault::open_with(&self.root, VaultOptions { watch, trash: TrashPolicy::Dir(self.trash.clone()) }).unwrap();
        assert!(v.wait_ready(Duration::from_secs(10)));
        v
    }
}

pub fn rp(s: &str) -> RelPath {
    RelPath::new(s).unwrap()
}

pub fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

pub fn child_names(v: &Vault, dir: &str) -> Vec<String> {
    let s = v.snapshot();
    let id = s.find(&rp(dir)).expect("dir in snapshot");
    s.children(id).iter().map(|c| s.node(*c).name.clone()).collect()
}

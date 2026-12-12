//! Test harness: an APFS clone of the W09 structural replica (synthetic text only) in a temp dir,
//! a vault without the watcher, a blocking-built index, a journal, a trash dir — never ~/.Trash.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use sage_tools::{InternalServer, Journal, Permissions, Scope, ToolCall, ToolRegistry, TurnBinding, TurnId};
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, TrashPolicy, Vault, VaultOptions};
use serde_json::Value;

pub const NOW: &str = "2026-12-12T10:00:00+03:00";

pub fn now() -> DateTime<FixedOffset> {
    DateTime::parse_from_rfc3339(NOW).unwrap()
}

pub fn replica_src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/structural-replica")
}

pub fn manifest() -> Value {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/structural-replica.manifest.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

pub struct Env {
    pub tmp: tempfile::TempDir,
    pub root: PathBuf,
    pub vault: Vault,
    pub index: SearchIndex,
    pub journal: Journal,
}

impl Env {
    /// A fresh clone of the replica.
    pub fn replica() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        let st = Command::new("cp").arg("-cR").arg(replica_src()).arg(&root).status().unwrap();
        assert!(st.success(), "cp -cR replica");
        Env::open(tmp, root)
    }

    /// An empty vault with the given files.
    pub fn with_files(files: &[(&str, &str)]) -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("vault");
        std::fs::create_dir_all(&root).unwrap();
        for (p, text) in files {
            let f = root.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, text).unwrap();
        }
        Env::open(tmp, root)
    }

    fn open(tmp: tempfile::TempDir, root: PathBuf) -> Env {
        let trash = tmp.path().join("trash");
        std::fs::create_dir_all(&trash).unwrap();
        let vault = Vault::open_with(&root, VaultOptions { watch: false, trash: TrashPolicy::Dir(trash) }).unwrap();
        assert!(vault.wait_ready(Duration::from_secs(30)));
        let index = SearchIndex::build_blocking(&vault);
        assert!(index.ready());
        let journal = Journal::open(&tmp.path().join("journal"), vault.clone()).unwrap();
        let root = vault.root().to_path_buf();
        Env { tmp, root, vault, index, journal }
    }

    /// An existing vault directory (an APFS clone made by the caller); journal/trash in a temp dir.
    pub fn at(root: &Path) -> Env {
        Env::open(tempfile::tempdir().unwrap(), root.to_path_buf())
    }

    pub fn binding(&self, cwd: &str) -> TurnBinding {
        let mut b = TurnBinding::new(self.vault.clone(), self.index.clone(), now());
        b.cwd = rel(cwd);
        b.journal = Some(self.journal.clone());
        b.permissions = Permissions::Test;
        b.turn = Some(TurnId::new());
        b
    }

    pub fn server(&self, cwd: &str) -> InternalServer {
        InternalServer::new(ToolRegistry::standard(), self.binding(cwd))
    }

    pub fn server_scoped(&self, scope: Scope) -> InternalServer {
        InternalServer::new(ToolRegistry::standard(), self.binding("").with_scope(scope))
    }

    pub fn read(&self, p: &str) -> String {
        std::fs::read_to_string(self.root.join(p)).unwrap()
    }

    /// Every file under the root (relative path → bytes), hidden ones included.
    pub fn files(&self) -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        walk(&self.root, &self.root, &mut out);
        out.sort();
        out
    }
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.push((p.strip_prefix(root).unwrap().to_string_lossy().to_string() + "/", Vec::new()));
            walk(root, &p, out);
        } else {
            out.push((p.strip_prefix(root).unwrap().to_string_lossy().to_string(), std::fs::read(&p).unwrap()));
        }
    }
}

pub fn rel(s: &str) -> RelPath {
    RelPath::new(s).unwrap()
}

static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub fn call(s: &InternalServer, name: &str, args: Value) -> sage_tools::CallReply {
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    s.call(&ToolCall::new(format!("t{n}"), name, args))
}

/// `Done.data` of a successful call (panics with the error otherwise).
pub fn data(s: &InternalServer, name: &str, args: Value) -> Value {
    match call(s, name, args.clone()).outcome {
        sage_tools::ToolOutcome::Done { data, .. } => data,
        other => panic!("{name}({args}) → {other:?}"),
    }
}

pub fn err(s: &InternalServer, name: &str, args: Value) -> sage_tools::ToolError {
    match call(s, name, args.clone()).outcome {
        sage_tools::ToolOutcome::Failed(e) => e,
        other => panic!("{name}({args}) expected an error, got {other:?}"),
    }
}

pub fn paths(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap().to_string()).collect()
}

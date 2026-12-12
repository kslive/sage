//! Owner-data safety: base vaults are only ever read (hash-checked before/after a run); every scenario runs on a fresh
//! APFS clone inside the lab dir; bases outside the lab dir, the temp dir or the committed fixture are refused.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use xxhash_rust::xxh3::xxh3_128;

/// A separate, non-indexed directory unless `SAGE_EVAL_LAB` overrides it.
pub fn lab_dir() -> PathBuf {
    std::env::var_os("SAGE_EVAL_LAB")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let lab = std::env::var_os("SAGE_LAB").map(PathBuf::from).unwrap_or_else(|| {
                std::env::home_dir().expect("set SAGE_EVAL_LAB if HOME is unavailable").join("sage-rs-lab.noindex")
            });
            lab.join("SageEval")
        })
}

/// APFS clone of the owner's vault made by W20's `dev-import.sh`.
pub fn owner_clone_dir() -> PathBuf {
    lab_dir().join("vault")
}

fn canon(p: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(p)
}

/// The base vault must live in the lab dir, the system temp dir, or be the committed fixture.
pub fn check_base(base: &Path) -> Result<PathBuf, String> {
    let b = canon(base).map_err(|e| format!("{}: {e}", base.display()))?;
    let allowed: Vec<PathBuf> = [lab_dir(), std::env::temp_dir(), crate::replica::fixture_dir()]
        .iter()
        .filter_map(|p| canon(p).ok())
        .collect();
    if allowed.iter().any(|a| b.starts_with(a)) {
        Ok(b)
    } else {
        Err(format!(
            "refusing base vault {} — only clones under {} (or the committed replica) are evaluated",
            b.display(),
            lab_dir().display()
        ))
    }
}

/// xxh3-128 of every file (incl. `.git`) by relative path.
pub fn hash_tree(root: &Path) -> io::Result<BTreeMap<String, u128>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d)? {
            let e = e?;
            let ft = e.file_type()?;
            let p = e.path();
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().into_owned();
                out.insert(rel, xxh3_128(&fs::read(&p)?));
            }
        }
    }
    Ok(out)
}

pub fn changed(before: &BTreeMap<String, u128>, after: &BTreeMap<String, u128>) -> Vec<String> {
    let mut v: Vec<String> = before
        .iter()
        .filter(|(k, h)| after.get(*k) != Some(*h))
        .map(|(k, _)| k.clone())
        .chain(after.keys().filter(|k| !before.contains_key(*k)).cloned())
        .collect();
    v.sort();
    v
}

/// `cp -c -R` (APFS clone, no extra disk; retried once — clonefile occasionally reports a transient ENOENT under heavy
/// concurrent I/O) with a plain-copy fallback on other filesystems.
pub fn clone_tree(src: &Path, dst: &Path) -> io::Result<()> {
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p)?;
    }
    for _ in 0..2 {
        let out = Command::new("cp").arg("-c").arg("-R").arg(src).arg(dst).output()?;
        if out.status.success() {
            return Ok(());
        }
        let _ = fs::remove_dir_all(dst);
    }
    if Command::new("cp").arg("-R").arg(src).arg(dst).status()?.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("cp {} → {} failed", src.display(), dst.display())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_bases_outside_the_lab() {
        assert!(check_base(Path::new("/Users")).is_err());
        let t = tempfile::tempdir().unwrap();
        assert!(check_base(t.path()).is_ok());
    }

    #[test]
    fn clone_and_hash() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("a");
        fs::create_dir_all(src.join("x")).unwrap();
        fs::write(src.join("x/n.md"), "hi").unwrap();
        let before = hash_tree(&src).unwrap();
        clone_tree(&src, &t.path().join("b")).unwrap();
        fs::write(t.path().join("b/x/n.md"), "changed").unwrap();
        assert_eq!(changed(&before, &hash_tree(&src).unwrap()), Vec::<String>::new());
        assert_eq!(changed(&before, &hash_tree(&t.path().join("b")).unwrap()), vec!["x/n.md".to_string()]);
    }
}

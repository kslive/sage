//! Atomic write never leaves a partial note: a child process rewrites a 1 MiB note in a loop and is
//! SIGKILLed at varying moments; the note is always one complete version, and the hidden temp file a
//! kill can leave behind is invisible in the tree and deleted by the next build.

mod common;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use common::{TempVault, rp};
use sage_vault::{Vault, VaultOptions};

const SIZE: usize = 1 << 20;
const ENV: &str = "SAGE_VAULT_KILL_CHILD_ROOT";

fn version(byte: u8) -> String {
    String::from_utf8(vec![byte; SIZE]).unwrap()
}

/// The child: runs only when spawned by `kill_during_write_never_leaves_partial_files`.
#[test]
#[ignore = "child process of kill_during_write_never_leaves_partial_files"]
fn atomic_writer_child() {
    let Ok(root) = std::env::var(ENV) else { return };
    let v = Vault::open_with(&PathBuf::from(root), VaultOptions { watch: false, ..VaultOptions::default() }).unwrap();
    let (a, b) = (version(b'a'), version(b'b'));
    let p = rp("note.md");
    let mut flip = false;
    loop {
        v.write_atomic(&p, if flip { &b } else { &a }, None).unwrap();
        flip = !flip;
    }
}

#[test]
fn kill_during_write_never_leaves_partial_files() {
    let t = TempVault::new();
    fs::write(t.root.join("note.md"), version(b'a')).unwrap();
    let exe = std::env::current_exe().unwrap();
    let (a, b) = (version(b'a'), version(b'b'));
    for round in 0..16u64 {
        let mut child = Command::new(&exe)
            .args(["--ignored", "--exact", "atomic_writer_child", "--test-threads=1"])
            .env(ENV, &t.root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(40 + round * 17));
        child.kill().unwrap(); // SIGKILL
        child.wait().unwrap();
        let text = fs::read_to_string(t.root.join("note.md")).unwrap();
        assert!(text == a || text == b, "round {round}: partial note ({} bytes)", text.len());
    }
    // Leftover temp files (if a kill hit mid-write) are hidden, never in the tree, and cleaned up once
    // their writer is dead.
    let v = t.open();
    let s = v.snapshot();
    assert_eq!(s.len(), 2, "root + note.md only");
    let left: Vec<_> = fs::read_dir(&t.root)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "note.md")
        .collect();
    assert!(left.is_empty(), "stale temp files not cleaned: {left:?}");
}

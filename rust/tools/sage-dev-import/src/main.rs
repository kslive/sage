//! `sage-dev-import` — see the crate docs (`src/lib.rs`). Wrapped by `rust/scripts/dev-import.sh`
//! and `rust/scripts/live-qa.sh`.
//!
//!   sage-dev-import snapshot --out <dir.noindex/…> [--src-home <home>] [--vault <dir>]
//!   sage-dev-import install --from <snapshot> --home <home> [--fake-secrets]
//!
//! `install` prints `vault=<path>` last (the clone `sage.vault.path` must point at).

use std::path::PathBuf;

use sage_dev_import::{InstallOpts, SnapshotOpts, install, snapshot};

fn usage() -> ! {
    eprintln!(
        "usage: sage-dev-import snapshot --out <dir> [--src-home <home>] [--vault <dir>]\n       sage-dev-import install --from <snapshot> --home <home> [--fake-secrets]"
    );
    std::process::exit(2)
}

fn main() {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| usage());
    let (mut out, mut src_home, mut vault, mut from, mut home, mut fake) = (None, None, None, None, None, false);
    while let Some(a) = args.next() {
        let mut val = || PathBuf::from(args.next().unwrap_or_else(|| usage()));
        match a.as_str() {
            "--out" => out = Some(val()),
            "--src-home" => src_home = Some(val()),
            "--vault" => vault = Some(val()),
            "--from" => from = Some(val()),
            "--home" => home = Some(val()),
            "--fake-secrets" => fake = true,
            _ => usage(),
        }
    }
    let result = match cmd.as_str() {
        "snapshot" => {
            let src_home = src_home.or_else(|| std::env::var_os("HOME").map(PathBuf::from)).unwrap_or_else(|| usage());
            snapshot(&SnapshotOpts { src_home, vault, out: out.unwrap_or_else(|| usage()) })
        }
        "install" => install(&InstallOpts { from: from.unwrap_or_else(|| usage()), home: home.unwrap_or_else(|| usage()), fake_secrets: fake })
            .map(|i| {
                let mut r = i.report;
                r.push(format!("vault={}", i.vault.display()));
                r
            }),
        _ => usage(),
    };
    match result {
        Ok(lines) => lines.iter().for_each(|l| println!("{l}")),
        Err(e) => {
            eprintln!("sage-dev-import {cmd}: {e}");
            std::process::exit(1);
        }
    }
}

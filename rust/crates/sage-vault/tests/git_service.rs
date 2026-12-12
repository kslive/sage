//! Port of Projects/GitService/Tests/GitServiceTests.swift (7 tests: real `/usr/bin/git` + a local bare
//! remote, no network/token) + the 2.0 additions (`commit_paths`, `log`/`diff`/`show`).
//!
//! The owner's global git config signs commits (ssh), which could pop an agent prompt: every git process
//! of this test binary runs with an empty global config (`GIT_CONFIG_GLOBAL`) and no system config.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, Once};

use sage_core::git::GitSyncOutcome;
use sage_vault::git::{authed_https_remote, parse_symref_branch};
use sage_vault::{GitEvent, GitService, RelPath, TrashPolicy, Vault, VaultEvent, VaultOptions};

fn isolate_git() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let cfg = std::env::temp_dir().join("sage-vault-tests-empty-gitconfig");
        fs::write(&cfg, "").unwrap();
        // SAFETY: runs once, before this binary spawns any git process (every test calls it first).
        unsafe {
            std::env::set_var("GIT_CONFIG_GLOBAL", &cfg);
            std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        }
    });
}

struct Scene {
    _tmp: tempfile::TempDir,
    tmp: PathBuf,
}

impl Scene {
    fn new() -> Scene {
        isolate_git();
        let t = tempfile::Builder::new().prefix("sage-git").tempdir().unwrap();
        Scene { tmp: fs::canonicalize(t.path()).unwrap(), _tmp: t }
    }

    fn dir(&self, name: &str) -> PathBuf {
        let d = self.tmp.join(name);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn bare_remote(&self) -> PathBuf {
        let bare = self.dir("remote.git");
        git(&["init", "--bare", "-b", "main"], &bare);
        bare
    }

    fn clone(&self, bare: &Path, name: &str) -> PathBuf {
        git(&["clone", bare.to_str().unwrap(), self.tmp.join(name).to_str().unwrap()], &self.tmp);
        let c = self.tmp.join(name);
        git(&["config", "user.email", &format!("{name}@e")], &c);
        git(&["config", "user.name", name], &c);
        c
    }
}

/// Raw git for scene setup (fixed test identity).
fn git(args: &[&str], dir: &Path) -> (i32, String) {
    let o = Command::new("/usr/bin/git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "t@e")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "t@e")
        .output()
        .unwrap();
    let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&o.stderr));
    (o.status.code().unwrap_or(-1), s.trim().to_owned())
}

fn write(text: &str, file: &str, d: &Path) {
    let p = d.join(file);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, text).unwrap();
}

fn read(file: &str, d: &Path) -> String {
    fs::read_to_string(d.join(file)).unwrap_or_default()
}

fn rp(s: &str) -> RelPath {
    RelPath::new(s).unwrap()
}

// MARK: - pure helpers

#[test]
fn authed_https_remote_builds_token_url() {
    assert_eq!(
        authed_https_remote("https://github.com/u/v.git", Some("T")).as_deref(),
        Some("https://x-access-token:T@github.com/u/v.git")
    );
    assert_eq!(authed_https_remote("git@github.com:u/v.git", Some("T")), None); // SSH
    assert_eq!(authed_https_remote("https://github.com/u/v.git", None), None);
    assert_eq!(authed_https_remote("https://github.com/u/v.git", Some("")), None);
    assert_eq!(
        authed_https_remote("https://old@github.com/u/v.git", Some("T")).as_deref(),
        Some("https://x-access-token:T@github.com/u/v.git")
    ); // replaces credentials
}

#[test]
fn parse_symref_branch_cases() {
    assert_eq!(parse_symref_branch("ref: refs/heads/main\tHEAD\nabc123\tHEAD").as_deref(), Some("main"));
    assert_eq!(parse_symref_branch("ref: refs/heads/master\tHEAD").as_deref(), Some("master"));
    assert_eq!(parse_symref_branch("abc123\tHEAD"), None);
    assert_eq!(parse_symref_branch(""), None);
}

// MARK: - integration (1.1.0)

/// pull really brings a change made on another device.
#[test]
fn sync_pulls_remote_updates() {
    let s = Scene::new();
    let bare = s.bare_remote();
    let a = s.dir("a");
    write("v1\n", "note.md", &a);
    let svc = GitService::new(&a);
    svc.connect(bare.to_str().unwrap(), "Sage · merge · test").unwrap();
    svc.sync("Sage · sync · test");

    let b = s.clone(&bare, "b");
    write("v1\nfrom-b\n", "note.md", &b);
    git(&["add", "-A"], &b);
    git(&["commit", "-m", "b edit"], &b);
    assert_eq!(git(&["push", "origin", "HEAD:main"], &b).0, 0);

    let outcome = svc.sync("Sage · sync · test");
    assert_eq!(read("note.md", &a), "v1\nfrom-b\n", "pull did not bring the remote change");
    assert!(!matches!(outcome, GitSyncOutcome::Failed { .. }), "{outcome:?}");
}

/// A rebase conflict does NOT break the repo: aborted, no markers in the note, not stuck.
#[test]
fn conflict_aborts_cleanly() {
    let s = Scene::new();
    let bare = s.bare_remote();
    let a = s.dir("a");
    write("line1\n", "note.md", &a);
    let svc = GitService::new(&a);
    svc.connect(bare.to_str().unwrap(), "Sage · merge · test").unwrap();
    svc.sync("Sage · sync · test");

    let b = s.clone(&bare, "b");
    write("line1-from-b\n", "note.md", &b);
    git(&["add", "-A"], &b);
    git(&["commit", "-m", "b"], &b);
    git(&["push", "origin", "HEAD:main"], &b);

    write("line1-from-a\n", "note.md", &a);
    let outcome = svc.sync("Sage · sync · test");
    assert!(matches!(outcome, GitSyncOutcome::Conflict { .. }), "expected conflict, got {outcome:?}");
    assert!(!read("note.md", &a).contains("<<<<<<<"), "conflict markers leaked into the note");
    assert_eq!(read("note.md", &a), "line1-from-a\n", "local version lost");
    assert!(!a.join(".git/rebase-merge").exists(), "repo stuck mid-rebase");
}

/// connect to a NON-empty remote brings the other device's notes into a fresh vault.
#[test]
fn connect_adopts_remote_notes() {
    let s = Scene::new();
    let bare = s.bare_remote();
    let seed = s.clone(&bare, "seed");
    write("seeded note\n", "remote-note.md", &seed);
    git(&["add", "-A"], &seed);
    git(&["commit", "-m", "seed"], &seed);
    git(&["push", "origin", "HEAD:main"], &seed);

    let fresh = s.dir("fresh");
    GitService::new(&fresh).connect(bare.to_str().unwrap(), "Sage · merge · test").unwrap();
    assert_eq!(read("remote-note.md", &fresh), "seeded note\n", "connect did not adopt the remote notes");
}

/// commit works thanks to the local identity (no "Please tell me who you are").
#[test]
fn commit_works_with_identity() {
    let s = Scene::new();
    let bare = s.bare_remote();
    let a = s.dir("a");
    write("x\n", "n.md", &a);
    let svc = GitService::new(&a);
    svc.connect(bare.to_str().unwrap(), "Sage · merge · test").unwrap();
    assert_eq!(svc.commit_all("m").unwrap(), 1);
    assert!(git(&["log", "--oneline"], &a).1.contains('m'));
    assert!(!git(&["config", "user.email"], &a).1.is_empty(), "committer identity not set");
}

/// sync uses the PROVIDED commit message (localized + dated in the UI layer).
#[test]
fn sync_uses_provided_commit_message() {
    let s = Scene::new();
    let bare = s.bare_remote();
    let a = s.dir("a");
    write("hello\n", "n.md", &a);
    let svc = GitService::new(&a);
    svc.connect(bare.to_str().unwrap(), "Sage · merge · test").unwrap();
    svc.sync("Sage · auto-sync · 2026-06-24 17:30");
    assert!(
        git(&["log", "--oneline"], &a).1.contains("Sage · auto-sync · 2026-06-24 17:30"),
        "sync did not use the provided message"
    );
}

// MARK: - 2.0: per-answer AI commit + read-only history

fn repo_with_commit(s: &Scene) -> PathBuf {
    let a = s.dir("vault");
    git(&["init", "-b", "main"], &a);
    write("base\n", "Work/U/Meetings/2026-12-01.md", &a);
    write("other\n", "Other.md", &a);
    git(&["add", "-A"], &a);
    git(&["commit", "-m", "init"], &a);
    a
}

#[test]
fn commit_paths_commits_only_given_paths() {
    let s = Scene::new();
    let a = repo_with_commit(&s);
    let svc = GitService::new(&a);
    // AI changed two notes (one new, one edited) and moved Other.md; the user has an unrelated edit
    // staged and another unstaged.
    write("edited\n", "Work/U/Meetings/2026-12-01.md", &a);
    write("new\n", "Work/W/Meetings/2026-12-01.md", &a);
    fs::create_dir_all(a.join("Archive")).unwrap();
    fs::rename(a.join("Other.md"), a.join("Archive/Other.md")).unwrap();
    write("user staged\n", "user-staged.md", &a);
    git(&["add", "user-staged.md"], &a);
    write("user unstaged\n", "user-unstaged.md", &a);

    let paths = [rp("Work/U/Meetings/2026-12-01.md"), rp("Work/W/Meetings/2026-12-01.md"), rp("Other.md"), rp("Archive/Other.md")];
    let hash = svc.commit_paths(&paths, "Sage · AI · 3 notes").unwrap().expect("committed");
    let (_, files) = git(&["show", "--name-status", "--format=%s", &hash], &a);
    assert!(files.starts_with("Sage · AI · 3 notes"), "{files}");
    assert!(files.contains("Work/U/Meetings/2026-12-01.md") && files.contains("Work/W/Meetings/2026-12-01.md"), "{files}");
    assert!(files.contains("Archive/Other.md"), "{files}");
    assert!(!files.contains("user-staged.md") && !files.contains("user-unstaged.md"), "{files}");
    // The user's staged change is still staged, the unstaged file untouched.
    let (_, status) = git(&["status", "--porcelain"], &a);
    assert!(status.contains("A  user-staged.md"), "{status}");
    assert!(status.contains("?? user-unstaged.md"), "{status}");
    // Nothing left among the paths → None.
    assert_eq!(svc.commit_paths(&paths, "again").unwrap(), None);
    assert_eq!(svc.commit_paths(&[rp("never-existed.md")], "x").unwrap(), None);
}

#[test]
fn commit_paths_not_a_repo_and_first_commit_and_subfolder_vault() {
    let s = Scene::new();
    let plain = s.dir("plain");
    write("x", "a.md", &plain);
    assert_eq!(GitService::new(&plain).commit_paths(&[rp("a.md")], "m").unwrap(), None);

    // First commit of a fresh repo.
    let fresh = s.dir("fresh");
    git(&["init", "-b", "main"], &fresh);
    write("x", "Папка с пробелом/заметка 1.md", &fresh);
    let h = GitService::new(&fresh).commit_paths(&[rp("Папка с пробелом/заметка 1.md")], "first").unwrap();
    assert!(h.is_some());
    assert_eq!(git(&["log", "--format=%s"], &fresh).1, "first");

    // Vault = a sub-folder of a bigger repository: paths stay vault-relative.
    let repo = s.dir("repo");
    git(&["init", "-b", "main"], &repo);
    write("outside", "README.md", &repo);
    let vault = repo.join("notes");
    write("inside", "n.md", &vault);
    let svc = GitService::new(&vault);
    let h = svc.commit_paths(&[rp("n.md")], "notes only").unwrap().expect("commit");
    let (_, files) = git(&["show", "--name-only", "--format=", &h], &repo);
    assert_eq!(files, "notes/n.md");
    assert_eq!(svc.show(&rp("n.md"), "HEAD").unwrap(), "inside");
    assert!(svc.show(&rp("README.md"), "HEAD").is_err(), "show can't reach outside the vault");
}

#[test]
fn commit_paths_emits_git_event_through_vault() {
    let s = Scene::new();
    let a = repo_with_commit(&s);
    let trash = s.dir("trash");
    let v = Vault::open_with(&a, VaultOptions { watch: false, trash: TrashPolicy::Dir(trash) }).unwrap();
    let got: Arc<Mutex<Vec<VaultEvent>>> = Arc::default();
    let sink = got.clone();
    let _sub = v.subscribe(Arc::new(move |e| {
        if matches!(e, VaultEvent::Git(_)) {
            sink.lock().unwrap().push(e.clone());
        }
    }));
    let p = rp("Work/U/Meetings/2026-12-01.md");
    let etag = v.read(&p).unwrap().etag;
    v.write_atomic(&p, "ai edit\n", Some(&etag)).unwrap();
    let hash = v.git().commit_paths(std::slice::from_ref(&p), "Sage · AI").unwrap().unwrap();
    let ev = got.lock().unwrap().clone();
    assert_eq!(ev, [VaultEvent::Git(GitEvent::Committed { hash, message: "Sage · AI".into(), paths: vec![p] })]);
}

#[test]
fn log_diff_show_read_only() {
    let s = Scene::new();
    let a = repo_with_commit(&s);
    let svc = GitService::new(&a);
    let p = rp("Work/U/Meetings/2026-12-01.md");
    write("second\n", p.as_str(), &a);
    svc.commit_paths(std::slice::from_ref(&p), "second").unwrap().unwrap();
    write("third (uncommitted)\n", p.as_str(), &a);

    let log = svc.log(Some(&p), 10).unwrap();
    assert_eq!(log.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["second", "init"]);
    assert_eq!(log[0].hash.len(), 40);
    assert!(log[0].hash.starts_with(&log[0].short_hash));
    assert_eq!(svc.log(Some(&rp("Other.md")), 10).unwrap().len(), 1);
    assert_eq!(svc.log(None, 1).unwrap().len(), 1);
    assert_eq!(svc.recent_commits(5).len(), 2);

    let d = svc.diff(&p, None).unwrap();
    assert!(d.contains("-second") && d.contains("+third (uncommitted)"), "{d}");
    let d = svc.diff(&p, Some("HEAD~1")).unwrap();
    assert!(d.contains("-base") && d.contains("+third (uncommitted)"), "{d}");
    write("brand new\n", "Untracked.md", &a);
    assert!(svc.diff(&rp("Untracked.md"), None).unwrap().contains("+brand new"));

    assert_eq!(svc.show(&p, "HEAD~1").unwrap(), "base\n");
    assert_eq!(svc.show(&p, "HEAD").unwrap(), "second\n");
    assert!(svc.show(&p, "--output=/tmp/x").is_err());
    assert!(svc.diff(&p, Some("HEAD:Other.md")).is_err());
    // Read-only: nothing staged or committed by the queries.
    // (the helper trims, so the leading " M" space is gone)
    assert_eq!(git(&["status", "--porcelain"], &a).1, "M Work/U/Meetings/2026-12-01.md\n?? Untracked.md");
    let info = svc.info().unwrap();
    assert!(!info.is_clean && info.branch == "main" && info.remote_url == "—");
    assert!(GitService::new(&s.dir("none")).log(None, 5).is_err());
}

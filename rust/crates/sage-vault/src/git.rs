//! Git integration over the system `git` (GitService.swift). Blocking — call off the main thread.
//!
//! Writes (`connect`, `commit_all`, `commit_paths`, `push`, `sync`, `disconnect`) are serialized by one
//! lock (the Swift actor: no `index.lock` races between manual sync, auto-sync and AI commits); reads
//! run concurrently. `GIT_TERMINAL_PROMPT=0` always; the token is injected only into the transport
//! URL of fetch/pull/push (`https://x-access-token:<token>@host/path`), never stored in the remote.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sage_core::git::{GitCommit, GitRepoInfo, GitSyncOutcome};

use crate::RelPath;
use crate::events::{Subscribers, VaultEvent};

const GIT_PATH: &str = "/usr/bin/git";
/// Local commands (status, add, commit, config, log).
const LOCAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Read-only queries for the tool layer.
const READ_TIMEOUT: Duration = Duration::from_secs(15);
/// fetch / pull / push / ls-remote.
const NETWORK_TIMEOUT: Duration = Duration::from_secs(120);

/// Returns the git token for this vault (sage-app: per-vault account, then the legacy one —
/// GitService.swift:58-63). Never logged.
pub type TokenSource = Arc<dyn Fn() -> Option<String> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitError {
    CommitFailed(String),
    PushFailed(String),
    ConnectConflict(String),
    NotARepository,
    /// A revision argument that could be an option or reach outside the vault.
    InvalidRev(String),
    /// Any other non-zero exit (first stderr line).
    Failed(String),
    Timeout,
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::CommitFailed(m) => write!(f, "commit: {m}"),
            GitError::PushFailed(m) => write!(f, "push: {m}"),
            GitError::ConnectConflict(file) => write!(f, "merge conflict: {file}"),
            GitError::NotARepository => f.write_str("not a git repository"),
            GitError::InvalidRev(r) => write!(f, "invalid revision: {r:?}"),
            GitError::Failed(m) => write!(f, "git: {m}"),
            GitError::Timeout => f.write_str("git timed out"),
        }
    }
}

impl std::error::Error for GitError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitEvent {
    Committed { hash: String, message: String, paths: Vec<RelPath> },
    Synced(GitSyncOutcome),
    Connected,
    Disconnected,
}

struct Output {
    code: i32,
    out: Vec<u8>,
    err: String,
}

impl Output {
    /// Swift `run(...).out`: UTF-8, trimmed of whitespace and newlines.
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.out).trim().to_owned()
    }
}

pub struct GitService {
    root: PathBuf,
    token: RwLock<Option<TokenSource>>,
    write_lock: Mutex<()>,
    subscribers: Arc<Subscribers>,
}

impl std::fmt::Debug for GitService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitService").field("root", &self.root).finish_non_exhaustive()
    }
}

// MARK: - pure helpers (tested)

/// HTTPS remote with the token (`https://x-access-token:<token>@host/path`); `None` for non-HTTPS
/// remotes or an empty token. Existing credentials are replaced. GitService.swift:39-44.
pub fn authed_https_remote(remote: &str, token: Option<&str>) -> Option<String> {
    let stripped = remote.strip_prefix("https://")?;
    let token = token.filter(|t| !t.is_empty())?;
    let host_path = if stripped.contains('@') { stripped.rsplit('@').next().unwrap_or("") } else { stripped };
    Some(format!("https://x-access-token:{token}@{host_path}"))
}

/// Branch from `git ls-remote --symref <url> HEAD` (`ref: refs/heads/<branch>\tHEAD`). GitService.swift:48-56.
pub fn parse_symref_branch(output: &str) -> Option<String> {
    for line in output.split('\n').filter(|l| l.starts_with("ref:")) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2
            && let Some(b) = parts[1].strip_prefix("refs/heads/")
        {
            return Some(b.to_owned());
        }
    }
    None
}

/// First non-blank stderr line, ≤ 120 chars; `""` when git said nothing (UI shows its localized
/// generic error — 1.x hard-coded "ошибка git"). GitService.swift:224-229.
pub fn short_reason(err: &str) -> String {
    let line = err.split('\n').find(|l| !l.trim().is_empty()).unwrap_or(err);
    line.trim().chars().take(120).collect()
}

fn check_rev(rev: &str) -> Result<(), GitError> {
    let bad = rev.is_empty()
        || rev.len() > 200
        || rev.starts_with('-')
        || rev.contains(':')
        || rev.chars().any(|c| c.is_whitespace() || c.is_control());
    if bad { Err(GitError::InvalidRev(rev.to_owned())) } else { Ok(()) }
}

/// Paths of `git status --porcelain -z` (repo-root relative); rename/copy entries carry the source too.
fn parse_porcelain_z(out: &[u8]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut fields = out.split(|b| *b == 0).filter(|f| !f.is_empty());
    while let Some(f) = fields.next() {
        if f.len() < 4 {
            continue;
        }
        let (x, y) = (f[0], f[1]);
        paths.push(String::from_utf8_lossy(&f[3..]).into_owned());
        if (matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C'))
            && let Some(src) = fields.next()
        {
            paths.push(String::from_utf8_lossy(src).into_owned());
        }
    }
    paths
}

impl GitService {
    /// Service for the repository containing `root` (the vault folder).
    pub fn new(root: &Path) -> GitService {
        GitService::with_subscribers(root, Arc::default())
    }

    pub(crate) fn with_subscribers(root: &Path, subscribers: Arc<Subscribers>) -> GitService {
        GitService { root: root.to_path_buf(), token: RwLock::new(None), write_lock: Mutex::new(()), subscribers }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Installed by sage-app (secrets lookup). `None` = no token (SSH remotes, public repos).
    pub fn set_token_source(&self, source: Option<TokenSource>) {
        *self.token.write().unwrap_or_else(|e| e.into_inner()) = source;
    }

    fn emit(&self, e: GitEvent) {
        self.subscribers.emit(&VaultEvent::Git(e));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write_lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn spawn(&self, args: &[&str], timeout: Duration, read_only: bool) -> Output {
        let mut cmd = Command::new(GIT_PATH);
        cmd.arg("-C").arg(&self.root).args(args).env("GIT_TERMINAL_PROMPT", "0");
        if read_only {
            // Status/diff must not take index.lock behind a concurrent sync.
            cmd.env("GIT_OPTIONAL_LOCKS", "0");
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return Output { code: -1, out: Vec::new(), err: e.to_string() },
        };
        let mut so = child.stdout.take().expect("piped");
        let mut se = child.stderr.take().expect("piped");
        let t_out = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = so.read_to_end(&mut b);
            b
        });
        let t_err = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = se.read_to_end(&mut b);
            b
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Some(s),
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                Err(_) => break None,
            }
        };
        let out = t_out.join().unwrap_or_default();
        let err = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
        match status {
            Some(s) => Output { code: s.code().unwrap_or(-1), out, err },
            None => Output { code: -2, out, err: "timeout".into() },
        }
    }

    fn run(&self, args: &[&str]) -> Output {
        self.spawn(args, LOCAL_TIMEOUT, false)
    }

    fn run_net(&self, args: &[&str]) -> Output {
        self.spawn(args, NETWORK_TIMEOUT, false)
    }

    fn run_read(&self, args: &[&str]) -> Output {
        self.spawn(args, READ_TIMEOUT, true)
    }

    fn authed_remote(&self) -> Option<String> {
        let remote = self.run_read(&["remote", "get-url", "origin"]).text();
        let token = self.token.read().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|f| f());
        authed_https_remote(&remote, token.as_deref())
    }

    /// fetch/pull/push target: the authed HTTPS URL or the named `origin`.
    fn transport(&self) -> String {
        self.authed_remote().unwrap_or_else(|| "origin".into())
    }

    fn current_branch(&self) -> String {
        let b = self.run_read(&["rev-parse", "--abbrev-ref", "HEAD"]).text();
        if b.is_empty() || b == "HEAD" { "main".into() } else { b }
    }

    fn has_commits(&self) -> bool {
        self.run_read(&["rev-parse", "--verify", "--quiet", "HEAD"]).code == 0
    }

    fn ref_exists(&self, r: &str) -> bool {
        self.run_read(&["rev-parse", "--verify", "--quiet", r]).code == 0
    }

    /// Remote default branch: symref HEAD, then origin/main|master tracking refs, else `main`.
    fn remote_default_branch(&self, transport: &str) -> String {
        let sym = self.run_net(&["ls-remote", "--symref", transport, "HEAD"]).text();
        if let Some(b) = parse_symref_branch(&sym) {
            return b;
        }
        if self.ref_exists("refs/remotes/origin/main") {
            return "main".into();
        }
        if self.ref_exists("refs/remotes/origin/master") {
            return "master".into();
        }
        "main".into()
    }

    /// Committer identity: when no `user.email` is configured at all, set `sage@local` / `Sage`
    /// LOCALLY (never touches global config). GitService.swift:95-100.
    fn ensure_identity(&self) {
        if self.run(&["config", "user.email"]).text().is_empty() {
            self.run(&["config", "user.email", "sage@local"]);
            self.run(&["config", "user.name", "Sage"]);
        }
    }

    fn rebase_in_progress(&self) -> bool {
        let git = self.root.join(".git");
        git.join("rebase-merge").exists() || git.join("rebase-apply").exists()
    }

    fn unmerged_files(&self) -> String {
        self.run_read(&["diff", "--name-only", "--diff-filter=U"]).text()
    }

    fn first_conflict_file(&self) -> String {
        let out = self.unmerged_files();
        let first = out.split('\n').next().unwrap_or("");
        if first.is_empty() { "?".into() } else { first.to_owned() }
    }

    /// Vault folder's path inside the repository (`git rev-parse --show-prefix`, e.g. `"notes/"`).
    fn repo_prefix(&self) -> String {
        self.run_read(&["rev-parse", "--show-prefix"]).text()
    }

    // MARK: - API (1.1.0)

    pub fn is_repository(&self) -> bool {
        self.run_read(&["rev-parse", "--is-inside-work-tree"]).text() == "true"
    }

    /// Remote, branch, last commit date, clean flag; `None` outside a repository. Concurrent with sync.
    pub fn info(&self) -> Option<GitRepoInfo> {
        if !self.is_repository() {
            return None;
        }
        let remote = self.run_read(&["remote", "get-url", "origin"]).text();
        let branch = self.run_read(&["rev-parse", "--abbrev-ref", "HEAD"]).text();
        let clean = self.run_read(&["status", "--porcelain"]).text().is_empty();
        let last = self.run_read(&["log", "-1", "--format=%ct"]).text();
        Some(GitRepoInfo {
            remote_url: if remote.is_empty() { "—".into() } else { remote },
            branch: if branch.is_empty() { "main".into() } else { branch },
            last_sync: last.parse::<u64>().ok().map(|s| UNIX_EPOCH + Duration::from_secs(s)),
            is_clean: clean,
        })
    }

    /// init (if needed) → origin → identity → fetch → adopt the remote's default branch: checkout when
    /// the vault has no commits, merge (`--allow-unrelated-histories`) when it has; conflict → abort.
    /// GitService.swift:117-153.
    pub fn connect(&self, remote: &str, merge_message: &str) -> Result<(), GitError> {
        let _g = self.lock();
        if !self.is_repository() {
            self.run(&["init"]);
        }
        let existing = self.run(&["remote"]).text();
        if existing.contains("origin") {
            self.run(&["remote", "set-url", "origin", remote]);
        } else {
            self.run(&["remote", "add", "origin", remote]);
        }
        self.ensure_identity();
        let transport = self.transport();
        self.run_net(&["fetch", &transport, "+refs/heads/*:refs/remotes/origin/*"]);
        let rb = self.remote_default_branch(&transport);
        let remote_ref = format!("refs/remotes/origin/{rb}");
        let remote_has_branch = self.ref_exists(&remote_ref);
        let local_has_commits = self.has_commits();
        if remote_has_branch && !local_has_commits {
            self.run(&["checkout", "-B", &rb, &remote_ref]);
        } else if remote_has_branch {
            self.run(&["branch", "-M", &rb]);
            let merge = self.run(&["merge", &remote_ref, "--allow-unrelated-histories", "-m", merge_message]);
            if merge.code != 0 {
                let file = self.first_conflict_file();
                self.run(&["merge", "--abort"]);
                return Err(GitError::ConnectConflict(file));
            }
        } else if local_has_commits {
            self.run(&["branch", "-M", &rb]);
        } else {
            self.run(&["checkout", "-B", &rb]);
        }
        drop(_g);
        self.emit(GitEvent::Connected);
        Ok(())
    }

    fn commit_all_locked(&self, message: &str) -> Result<usize, GitError> {
        self.ensure_identity();
        let changed = self.run(&["status", "--porcelain"]).text();
        let count = if changed.is_empty() { 0 } else { changed.split('\n').count() };
        if count == 0 {
            return Ok(0);
        }
        self.run(&["add", "-A"]);
        let r = self.run(&["commit", "-m", message]);
        if r.code != 0 && !r.err.is_empty() {
            return Err(GitError::CommitFailed(r.err));
        }
        let hash = self.run_read(&["rev-parse", "--short", "HEAD"]).text();
        self.emit(GitEvent::Committed { hash, message: message.to_owned(), paths: Vec::new() });
        Ok(count)
    }

    /// `add -A` + commit of everything; returns the number of changed entries (0 = nothing to commit).
    pub fn commit_all(&self, message: &str) -> Result<usize, GitError> {
        let _g = self.lock();
        self.commit_all_locked(message)
    }

    /// The per-answer AI commit: commits ONLY `paths` (vault-relative; pass both sides of a move/rename),
    /// leaving the user's other staged or unstaged changes untouched. `Ok(None)` = not a repository or
    /// none of the paths changed; `Ok(Some(short hash))` otherwise.
    pub fn commit_paths(&self, paths: &[RelPath], message: &str) -> Result<Option<String>, GitError> {
        if paths.is_empty() || !self.is_repository() {
            return Ok(None);
        }
        let _g = self.lock();
        self.ensure_identity();
        let specs: Vec<&str> = paths.iter().map(|p| if p.is_root() { "." } else { p.as_str() }).collect();
        let mut args = vec!["--literal-pathspecs", "status", "--porcelain", "-z", "-uall", "--"];
        args.extend(&specs);
        let status = self.spawn(&args, LOCAL_TIMEOUT, true);
        if status.code != 0 {
            return Err(GitError::CommitFailed(short_reason(&status.err)));
        }
        let prefix = self.repo_prefix();
        // Porcelain paths are repo-root relative; with `-C <vault>` pathspecs are vault relative.
        let mut changed: Vec<String> = parse_porcelain_z(&status.out)
            .into_iter()
            .filter_map(|p| p.strip_prefix(prefix.as_str()).map(str::to_owned))
            .collect();
        changed.sort();
        changed.dedup();
        if changed.is_empty() {
            return Ok(None);
        }
        let mut add = vec!["--literal-pathspecs", "add", "-A", "--"];
        add.extend(changed.iter().map(String::as_str));
        let r = self.run(&add);
        if r.code != 0 {
            return Err(GitError::CommitFailed(short_reason(&r.err)));
        }
        let mut commit = vec!["--literal-pathspecs", "commit", "-m", message, "--"];
        commit.extend(changed.iter().map(String::as_str));
        let r = self.run(&commit);
        if r.code != 0 {
            return Err(GitError::CommitFailed(short_reason(&r.err)));
        }
        let hash = self.run_read(&["rev-parse", "--short", "HEAD"]).text();
        let rels = changed.iter().filter_map(|p| RelPath::new(p).ok()).collect();
        drop(_g);
        self.emit(GitEvent::Committed { hash: hash.clone(), message: message.to_owned(), paths: rels });
        Ok(Some(hash))
    }

    fn push_locked(&self) -> Result<(), GitError> {
        let br = self.current_branch();
        let r = match self.authed_remote() {
            Some(authed) => self.run_net(&["push", &authed, &format!("HEAD:{br}")]),
            None => self.run_net(&["push", "-u", "origin", &br]),
        };
        if r.code != 0 { Err(GitError::PushFailed(r.err)) } else { Ok(()) }
    }

    pub fn push(&self) -> Result<(), GitError> {
        let _g = self.lock();
        self.push_locked()
    }

    /// commit all → pull --rebase --autostash (when the remote has the branch) → push.
    /// Conflicts abort the rebase and report the first file. GitService.swift:167-199.
    pub fn sync(&self, message: &str) -> GitSyncOutcome {
        let outcome = self.sync_inner(message);
        self.emit(GitEvent::Synced(outcome.clone()));
        outcome
    }

    fn sync_inner(&self, message: &str) -> GitSyncOutcome {
        if !self.is_repository() {
            return GitSyncOutcome::NoRepo;
        }
        let _g = self.lock();
        self.ensure_identity();
        let committed = self.commit_all_locked(message).unwrap_or(0);
        let branch = self.current_branch();
        let transport = self.transport();
        let remote_has_branch = self.run_net(&["ls-remote", "--heads", &transport, &branch]).text().contains(&branch);
        if remote_has_branch {
            let pull = self.run_net(&["pull", "--rebase", "--autostash", &transport, &branch]);
            if pull.code != 0 {
                if self.rebase_in_progress() || !self.unmerged_files().is_empty() {
                    let file = self.first_conflict_file();
                    self.run(&["rebase", "--abort"]);
                    return GitSyncOutcome::Conflict { file };
                }
                if pull.err.to_lowercase().contains("unrelated histories") {
                    return GitSyncOutcome::UnrelatedHistories;
                }
                return GitSyncOutcome::Failed { reason: short_reason(&pull.err) };
            }
        }
        match self.push_locked() {
            Ok(()) if committed > 0 => GitSyncOutcome::Synced { pushed: committed as i64 },
            Ok(()) => GitSyncOutcome::UpToDate,
            Err(e) => GitSyncOutcome::Failed { reason: e.to_string() },
        }
    }

    /// Last `limit` commits (1.1.0 «Последние коммиты»); empty on any failure.
    pub fn recent_commits(&self, limit: usize) -> Vec<GitCommit> {
        self.log(None, limit).unwrap_or_default()
    }

    pub fn disconnect(&self) {
        let _g = self.lock();
        self.run(&["remote", "remove", "origin"]);
        drop(_g);
        self.emit(GitEvent::Disconnected);
    }

    // MARK: - read-only history for the tool layer (git_log / git_diff / git_show)

    /// Commits touching `path` (`--follow` for a note) or the whole repository, newest first.
    pub fn log(&self, path: Option<&RelPath>, limit: usize) -> Result<Vec<GitCommit>, GitError> {
        if !self.is_repository() {
            return Err(GitError::NotARepository);
        }
        if !self.has_commits() {
            return Ok(Vec::new());
        }
        let n = limit.to_string();
        let mut args = vec!["--literal-pathspecs", "log", "-n", &n, "--format=%H%x1f%h%x1f%s%x1f%an%x1f%ct"];
        if let Some(p) = path {
            if p.is_markdown() {
                args.push("--follow");
            }
            args.push("--");
            args.push(if p.is_root() { "." } else { p.as_str() });
        }
        let r = self.spawn(&args, READ_TIMEOUT, true);
        if r.code == -2 {
            return Err(GitError::Timeout);
        }
        if r.code != 0 {
            return Err(GitError::Failed(short_reason(&r.err)));
        }
        Ok(String::from_utf8_lossy(&r.out)
            .lines()
            .filter_map(|line| {
                let parts: Vec<&str> = line.split('\u{1f}').collect();
                if parts.len() != 5 {
                    return None;
                }
                let date = parts[4].parse::<u64>().map_or(SystemTime::now(), |s| UNIX_EPOCH + Duration::from_secs(s));
                Some(GitCommit {
                    hash: parts[0].to_owned(),
                    short_hash: parts[1].to_owned(),
                    subject: parts[2].to_owned(),
                    author: parts[3].to_owned(),
                    date,
                })
            })
            .collect())
    }

    /// Unified diff of `path`: `rev = None` → uncommitted changes against HEAD (an untracked note is
    /// shown as a full addition); `Some(rev)` → `rev` against the working tree.
    pub fn diff(&self, path: &RelPath, rev: Option<&str>) -> Result<String, GitError> {
        if let Some(r) = rev {
            check_rev(r)?;
        }
        if !self.is_repository() {
            return Err(GitError::NotARepository);
        }
        let spec = if path.is_root() { "." } else { path.as_str() };
        let base = match rev {
            Some(r) => r.to_owned(),
            None if self.has_commits() => "HEAD".to_owned(),
            None => String::new(),
        };
        let mut args = vec!["--literal-pathspecs", "diff", "--no-color", "--no-ext-diff"];
        if !base.is_empty() {
            args.push(&base);
        }
        args.extend(["--", spec]);
        let r = self.spawn(&args, READ_TIMEOUT, true);
        if r.code != 0 {
            return Err(if r.code == -2 { GitError::Timeout } else { GitError::Failed(short_reason(&r.err)) });
        }
        if r.out.is_empty() && rev.is_none() && !path.is_root() {
            let tracked = self.run_read(&["--literal-pathspecs", "ls-files", "--error-unmatch", "--", spec]).code == 0;
            if !tracked && self.root.join(spec).is_file() {
                // `--no-index` exits 1 when the files differ.
                let r = self.spawn(&["diff", "--no-color", "--no-index", "--", "/dev/null", spec], READ_TIMEOUT, true);
                if r.code == 0 || r.code == 1 {
                    return Ok(String::from_utf8_lossy(&r.out).into_owned());
                }
            }
        }
        Ok(String::from_utf8_lossy(&r.out).into_owned())
    }

    /// Content of `path` at `rev` (`git show <rev>:./<path>`, vault-relative so it can't reach outside).
    pub fn show(&self, path: &RelPath, rev: &str) -> Result<String, GitError> {
        check_rev(rev)?;
        if path.is_root() {
            return Err(GitError::Failed("a file path is required".into()));
        }
        if !self.is_repository() {
            return Err(GitError::NotARepository);
        }
        let object = format!("{rev}:./{}", path.as_str());
        let r = self.spawn(&["show", "--no-color", &object], READ_TIMEOUT, true);
        if r.code != 0 {
            return Err(if r.code == -2 { GitError::Timeout } else { GitError::Failed(short_reason(&r.err)) });
        }
        Ok(String::from_utf8_lossy(&r.out).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_reason_and_rev_checks() {
        assert_eq!(short_reason("\n  fatal: boom  \nmore"), "fatal: boom");
        assert_eq!(short_reason(""), "");
        assert_eq!(short_reason(&"x".repeat(300)).len(), 120);
        for ok in ["HEAD", "HEAD~3", "abc123", "main", "HEAD~2..HEAD", "v1.0"] {
            assert!(check_rev(ok).is_ok(), "{ok}");
        }
        for bad in ["", "--output=/tmp/x", "HEAD:../x", "a b", "a\nb"] {
            assert!(check_rev(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn porcelain_z_parsing() {
        let out = b"?? new.md\0 D old.md\0R  b.md\0a.md\0 M dir/c d.md\0";
        assert_eq!(parse_porcelain_z(out), ["new.md", "old.md", "b.md", "a.md", "dir/c d.md"]);
    }
}

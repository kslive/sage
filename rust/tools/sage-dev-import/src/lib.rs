//! Dev data import for the side-by-side build «Sage RS» (specs/03 §8, WORK.md W20).
//!
//! Two steps, both wrapped by `rust/scripts/dev-import.sh` (and `install` per launch by
//! `rust/scripts/live-qa.sh`):
//!
//! * [`snapshot`] reads the installed Sage 1.x data **read-only** — `~/Library/Application
//!   Support/Sage`, the `com.sage.app` defaults domain and the vault it points to — into a lab
//!   snapshot directory (always under a `*.noindex` component: Spotlight never indexes the note
//!   clones). Directories are APFS clones (`clonefile(2)`, no extra disk space); `chats.json` is a
//!   consistent read (size/mtime stable, valid JSON); the DeepSeek/GLM keys are decrypted with the
//!   prod salt and re-encrypted with the dev salt (git tokens never leave); the defaults are
//!   filtered (no vault bookmark/path, git, updater, build stamp, tombstones, AppKit state); the
//!   vault clone loses its git remotes so nothing can ever be pushed to the owner's repository.
//! * [`install`] turns a snapshot into the dev data of a home (the real one or a live-QA temp
//!   home): `<home>/Library/Application Support/Sage RS` is rebuilt (vault clone under
//!   `Vault.noindex/`, `chats.json` with every vault path retargeted to that clone, secrets) and
//!   model clones are added to `<home>/Library/Caches/Sage RS/models`. Defaults are written by the
//!   shell (`defaults import` of the snapshot's `defaults.plist` + `sage.vault.path`).
//!
//! Every write goes through a [`Guard`]: it panics on any path outside the allowed roots or inside
//! the originals (prod Application Support, prod caches, the vault, the snapshot being read).

use std::ffi::{CString, c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

pub mod defaults;

/// `AppIdentity::dir_name` of the prod flavor (= Sage 1.1.0) and of the dev flavor (`sage_app::flavor`).
pub const PROD_DIR: &str = "Sage";
pub const DEV_DIR: &str = "Sage RS";
/// Defaults domains (bundle ids) of the prod and dev flavors.
pub const PROD_DOMAIN: &str = "com.sage.app";
pub const DEV_DOMAIN: &str = "com.sage.app.rs";
/// Secret-file salts (`sage_app::flavor::{PROD_FLAVOR, DEV_FLAVOR}.secret_salt`, `SecretStore.swift:28`).
pub const PROD_SALT: &str = "com.sage.app.secret-store.v1";
pub const DEV_SALT: &str = "com.sage.app.rs.secret-store.v1";
/// Directory of the vault clone inside the dev Application Support (`*.noindex`: no Spotlight).
pub const VAULT_DIR: &str = "Vault.noindex";
pub const SNAPSHOT_META: &str = "snapshot.json";
pub const DEFAULTS_FILE: &str = "defaults.plist";
/// Secret accounts carried into the dev data (re-encrypted). Git tokens are never imported.
pub const IMPORTED_ACCOUNTS: &[&str] = &["sage.deepseek.key", "sage.glm.key"];
/// Prefix of the git token accounts (`sage.git.token`, `sage.git.token:<vault path>`).
pub const GIT_TOKEN_ACCOUNT: &str = "sage.git.token";
/// Key written instead of the real ones for live-QA homes (`install --fake-secrets`): cloud
/// requests there go to the `SAGE_CLOUD_BASE` mock and must never carry a real key.
pub const QA_FAKE_KEY: &str = "sk-sage-qa-mock-0000000000000000";
/// Speech model kinds of `<AS>/Sage/models/<kind>/<id>` carried over (Whisper is dropped in 2.0).
pub const SPEECH_KINDS: &[&str] = &["tinyasr", "gigaam"];

pub type Result<T, E = String> = std::result::Result<T, E>;

pub fn app_support(home: &Path, dir: &str) -> PathBuf {
    home.join("Library/Application Support").join(dir)
}

pub fn caches(home: &Path, dir: &str) -> PathBuf {
    home.join("Library/Caches").join(dir)
}

/// The vault clone of a dev home: `<AS>/Sage RS/Vault.noindex/<vault name>`.
pub fn dev_vault(home: &Path, vault_name: &str) -> PathBuf {
    app_support(home, DEV_DIR).join(VAULT_DIR).join(vault_name)
}

// -------------------------------------------------------------------------------------- guard

/// Write-target check: a path must be inside one of `allowed` and inside none of `forbidden`.
pub struct Guard {
    allowed: Vec<PathBuf>,
    forbidden: Vec<PathBuf>,
}

impl Guard {
    pub fn new(allowed: Vec<PathBuf>, forbidden: Vec<PathBuf>) -> Guard {
        for a in &allowed {
            for f in &forbidden {
                assert!(!a.starts_with(f) && !f.starts_with(a), "guard: allowed root {} overlaps the owner's data {}", a.display(), f.display());
            }
        }
        Guard { allowed, forbidden }
    }

    /// Panics unless `p` may be written.
    pub fn check(&self, p: &Path) {
        assert!(p.is_absolute(), "refusing to write a relative path: {}", p.display());
        assert!(!p.components().any(|c| c.as_os_str() == ".."), "refusing to write a path with '..': {}", p.display());
        assert!(self.allowed.iter().any(|a| p.starts_with(a)), "refusing to write outside the dev/snapshot roots: {}", p.display());
        assert!(!self.forbidden.iter().any(|f| p.starts_with(f)), "refusing to write the owner's data: {}", p.display());
    }

    pub fn mkdirs(&self, p: &Path) -> Result<()> {
        self.check(p);
        std::fs::create_dir_all(p).map_err(|e| format!("mkdir {}: {e}", p.display()))
    }

    fn mkdir_private(&self, p: &Path) -> Result<()> {
        self.check(p);
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p).map_err(|e| format!("mkdir {}: {e}", p.display()))
    }

    pub fn remove(&self, p: &Path) -> Result<()> {
        self.check(p);
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(p).map_err(|e| format!("rm {}: {e}", p.display())),
            Ok(_) => std::fs::remove_file(p).map_err(|e| format!("rm {}: {e}", p.display())),
            Err(_) => Ok(()),
        }
    }

    /// Atomic write (temp file + rename) with the given mode.
    pub fn write(&self, p: &Path, data: &[u8], mode: u32) -> Result<()> {
        self.check(p);
        let name = p.file_name().ok_or_else(|| format!("no file name: {}", p.display()))?;
        let tmp = p.with_file_name(format!(".{}.import-tmp", name.to_string_lossy()));
        self.check(&tmp);
        std::fs::write(&tmp, data).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode)).map_err(|e| format!("chmod {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, p).map_err(|e| format!("rename → {}: {e}", p.display()))
    }

    /// APFS clone of a file or a whole directory tree; `dst` must not exist, its parent must.
    pub fn clone_tree(&self, src: &Path, dst: &Path) -> Result<()> {
        self.check(dst);
        unsafe extern "C" {
            fn clonefile(src: *const c_char, dst: *const c_char, flags: u32) -> c_int;
        }
        const CLONE_NOFOLLOW: u32 = 0x0001;
        let c = |p: &Path| CString::new(p.as_os_str().as_bytes()).map_err(|_| format!("NUL in {}", p.display()));
        let (s, d) = (c(src)?, c(dst)?);
        // SAFETY: two valid NUL-terminated paths; clonefile only reads `src`.
        let rc = unsafe { clonefile(s.as_ptr(), d.as_ptr(), CLONE_NOFOLLOW) };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("clonefile {} → {}: {}", src.display(), dst.display(), std::io::Error::last_os_error()))
        }
    }
}

// ------------------------------------------------------------------------------------- pieces

/// Defaults of `com.sage.app` carried into the dev domain: `sage.*` keys except the vault
/// location (the bookmark would resolve to the owner's real vault; the path is retargeted to the
/// clone), git (remote/sync: never against the owner's repository), updater state, the build
/// stamp and secret tombstones. AppKit keys (window frames, open-panel state) are dropped.
pub fn keep_default_key(key: &str) -> bool {
    use sage_core::keys;
    key.starts_with("sage.")
        && ![keys::VAULT_BOOKMARK, keys::VAULT_PATH, keys::BUILD].contains(&key)
        && !key.starts_with("sage.git.")
        && !key.starts_with("sage.update.")
        && !key.starts_with(keys::SECRET_TOMBSTONE_PREFIX)
}

/// Retargets the vault paths of a 1.x `chats.json` value (`vaultPath` of a session and the
/// `path` of a file/folder context, specs/03 §6.2): `from` or `from/…` → `to` / `to/…`.
/// Returns the number of rewritten strings.
pub fn rewrite_vault_paths(v: &mut Value, from: &str, to: &str) -> usize {
    let mut n = 0;
    match v {
        Value::Object(map) => {
            for (k, child) in map.iter_mut() {
                if matches!(k.as_str(), "vaultPath" | "path")
                    && let Value::String(s) = child
                    && let Some(rest) = s.strip_prefix(from)
                    && (rest.is_empty() || rest.starts_with('/'))
                {
                    *s = format!("{to}{rest}");
                    n += 1;
                } else {
                    n += rewrite_vault_paths(child, from, to);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                n += rewrite_vault_paths(item, from, to);
            }
        }
        _ => {}
    }
    n
}

fn stamp(p: &Path) -> Option<(u64, SystemTime)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// Consistent read of a file another process rewrites atomically (1.x `chats.json`): size and
/// mtime unchanged across the read and, when `json` is set, the bytes parse as JSON. After 20
/// unstable tries the last read is returned with `consistent = false`.
pub fn consistent_read(p: &Path, json: bool) -> Result<(Vec<u8>, bool)> {
    let mut last = Vec::new();
    for _ in 0..20 {
        let before = stamp(p);
        last = std::fs::read(p).map_err(|e| format!("read {}: {e}", p.display()))?;
        let stable = before.is_some() && stamp(p) == before;
        if stable && (!json || serde_json::from_slice::<Value>(&last).is_ok()) {
            return Ok((last, true));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Ok((last, false))
}

fn platform_uuid() -> Result<String> {
    kit_platform::hw::platform_uuid().ok_or_else(|| "IOPlatformUUID unavailable: secrets cannot be re-encrypted".to_string())
}

fn secret_file_name(account: &str) -> String {
    kit_secrets::file_name::percent_encoded_alphanumerics(account)
}

/// Regular files (no dot files) and directories directly inside `dir`, sorted.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| !p.file_name().is_some_and(|n| n.as_bytes().starts_with(b"."))).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// 1.x model validity (`ModelStorage.swift:31-41`): `config.json` + at least one `.safetensors`.
fn valid_llm_dir(p: &Path) -> bool {
    p.join("config.json").is_file() && entries(p).iter().any(|f| f.extension().is_some_and(|e| e == "safetensors"))
}

fn count_files(dir: &Path, ext: Option<&str>) -> (u64, u64) {
    let (mut files, mut matching) = (0, 0);
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                stack.push(e.path());
            } else if t.is_file() {
                files += 1;
                if ext.is_some_and(|x| e.path().extension().is_some_and(|y| y == x)) {
                    matching += 1;
                }
            }
        }
    }
    (files, matching)
}

/// Removes every git remote of a vault clone (its `.git` must be a directory inside the clone:
/// a gitfile could point back at the owner's repository, so it is deleted instead).
fn strip_git_remotes(g: &Guard, clone: &Path, report: &mut Vec<String>) -> Result<()> {
    let git = clone.join(".git");
    match std::fs::symlink_metadata(&git) {
        Err(_) => return Ok(()),
        Ok(m) if !m.is_dir() => {
            g.remove(&git)?;
            report.push("vault: .git was a link/gitfile — removed from the clone".into());
            return Ok(());
        }
        Ok(_) => {}
    }
    g.check(&git.join("config"));
    let run = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(clone)
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .map_err(|e| format!("git: {e}"))
    };
    let out = run(&["rev-parse", "--absolute-git-dir"])?;
    let dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    if !out.status.success() || std::fs::canonicalize(&dir).ok() != std::fs::canonicalize(&git).ok() {
        return Err(format!("vault clone: git dir resolves to {} instead of the clone", dir.display()));
    }
    let remotes = run(&["remote"])?;
    let names: Vec<String> = String::from_utf8_lossy(&remotes.stdout).lines().map(str::to_owned).filter(|s| !s.is_empty()).collect();
    for name in &names {
        let o = run(&["remote", "remove", name])?;
        if !o.status.success() {
            return Err(format!("git remote remove {name}: {}", String::from_utf8_lossy(&o.stderr).trim()));
        }
    }
    report.push(format!("vault: {} git remote(s) removed from the clone", names.len()));
    Ok(())
}

// ----------------------------------------------------------------------------------- snapshot

pub struct SnapshotOpts {
    /// Home holding the installed Sage's data (the owner's real home).
    pub src_home: PathBuf,
    /// Vault to clone; `None` = `sage.vault.path` of the `com.sage.app` domain.
    pub vault: Option<PathBuf>,
    /// New snapshot directory (must not exist; needs a `*.noindex` path component).
    pub out: PathBuf,
}

/// Reads the installed Sage's data (read-only) into a new snapshot directory. Returns report lines.
pub fn snapshot(o: &SnapshotOpts) -> Result<Vec<String>> {
    let mut report = Vec::new();
    let src_as = app_support(&o.src_home, PROD_DIR);
    let src_caches = caches(&o.src_home, PROD_DOMAIN);
    let vault = match &o.vault {
        Some(v) => v.clone(),
        None => defaults::read_string(PROD_DOMAIN, sage_core::keys::VAULT_PATH)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .ok_or("com.sage.app has no sage.vault.path (pass --vault)")?,
    };
    let vault = std::fs::canonicalize(&vault).map_err(|e| format!("vault {}: {e}", vault.display()))?;
    let vault_name = vault.file_name().ok_or("vault path has no name")?.to_string_lossy().into_owned();
    if !o.out.components().any(|c| c.as_os_str().to_string_lossy().ends_with(".noindex")) {
        return Err(format!("{}: the snapshot must live under a *.noindex directory (Spotlight)", o.out.display()));
    }
    if o.out.exists() {
        return Err(format!("{} already exists", o.out.display()));
    }
    let g = Guard::new(vec![o.out.clone()], vec![src_as.clone(), src_caches, vault.clone()]);
    g.mkdirs(&o.out)?;

    // Vault: APFS clone, then cut every git remote of the clone.
    let vdst = o.out.join("Vault").join(&vault_name);
    g.mkdirs(vdst.parent().expect("parent"))?;
    g.clone_tree(&vault, &vdst)?;
    let (files, md) = count_files(&vdst, Some("md"));
    report.push(format!("vault: cloned {} ({files} files, {md} .md)", vault.display()));
    strip_git_remotes(&g, &vdst, &mut report)?;

    // Models: LLM snapshots (1.x layout models/llm/models/<org>/<repo>) and speech models.
    let mut models = Vec::new();
    let llm_root = src_as.join("models/llm/models");
    for org in entries(&llm_root).into_iter().filter(|p| p.is_dir()) {
        for repo in entries(&org).into_iter().filter(|p| p.is_dir()) {
            let rel = format!("llm/{}/{}", org.file_name().unwrap().to_string_lossy(), repo.file_name().unwrap().to_string_lossy());
            if !valid_llm_dir(&repo) {
                report.push(format!("model {rel}: incomplete (no config.json/.safetensors), skipped"));
                continue;
            }
            models.push(rel);
        }
    }
    for kind in SPEECH_KINDS {
        for id in entries(&src_as.join("models").join(kind)).into_iter().filter(|p| p.is_dir()) {
            models.push(format!("{kind}/{}", id.file_name().unwrap().to_string_lossy()));
        }
    }
    for rel in &models {
        let src = match rel.strip_prefix("llm/") {
            Some(r) => llm_root.join(r),
            None => src_as.join("models").join(rel),
        };
        let dst = o.out.join("Caches/models").join(rel);
        g.mkdirs(dst.parent().expect("parent"))?;
        g.clone_tree(&src, &dst)?;
        report.push(format!("model {rel}: cloned ({} bytes)", kit_platform::paths::dir_size(&dst)));
    }
    let (whisper, _) = count_files(&src_as.join("models/whisper"), None);
    if whisper > 0 {
        report.push(format!("models/whisper: {whisper} file(s) not imported (Whisper is dropped in 2.0)"));
    }

    // chats.json: consistent read, copied byte for byte (vault paths are retargeted at install).
    let chats = src_as.join("chats.json");
    let mut chats_meta = Value::Null;
    if chats.is_file() {
        let (bytes, ok) = consistent_read(&chats, true)?;
        let parsed = serde_json::from_slice::<Value>(&bytes).ok();
        let sessions = parsed.as_ref().and_then(|v| v.as_array().map(Vec::len));
        g.mkdirs(&o.out.join("AppSupport"))?;
        g.write(&o.out.join("AppSupport/chats.json"), &bytes, 0o644)?;
        report.push(format!(
            "chats.json: {} bytes, {}{}",
            bytes.len(),
            sessions.map_or("NOT decodable (copied raw)".to_string(), |n| format!("{n} session(s)")),
            if ok { "" } else { " — kept changing during the read" }
        ));
        chats_meta = json!({ "bytes": bytes.len(), "sessions": sessions, "decodable": parsed.is_some(), "consistent": ok });
    } else {
        report.push("chats.json: none".into());
    }

    // Secrets: DeepSeek/GLM keys re-encrypted with the dev salt; git tokens never leave.
    let mut secrets = Vec::new();
    let mut skipped = 0usize;
    let src_secrets = src_as.join("Secrets");
    let names: Vec<String> = entries(&src_secrets).iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
    if !names.is_empty() {
        let uuid = platform_uuid()?;
        let (src_key, dst_key) = (kit_secrets::derive_key(&uuid, PROD_SALT), kit_secrets::derive_key(&uuid, DEV_SALT));
        let dst_dir = o.out.join("AppSupport/Secrets");
        for name in &names {
            let Some(account) = IMPORTED_ACCOUNTS.iter().find(|a| secret_file_name(a) == *name) else {
                skipped += 1;
                continue;
            };
            let sealed = std::fs::read(src_secrets.join(name)).map_err(|e| format!("read secret: {e}"))?;
            let Some(plain) = kit_secrets::open(&src_key, &sealed) else {
                report.push(format!("secret {account}: cannot decrypt (sealed on another Mac?), skipped"));
                continue;
            };
            g.mkdir_private(&dst_dir)?;
            g.write(&dst_dir.join(name), &kit_secrets::seal(&dst_key, &plain), 0o600)?;
            secrets.push(account.to_string());
            report.push(format!("secret {account}: re-encrypted with the dev salt"));
        }
        let git = names.iter().filter(|n| n.starts_with(&secret_file_name(GIT_TOKEN_ACCOUNT))).count();
        report.push(format!("secrets: {skipped} not imported ({git} git token(s))"));
    }

    // Defaults: filtered copy of com.sage.app as a plist (imported by the shell).
    let f = defaults::export_filtered(PROD_DOMAIN, &keep_default_key, &o.out.join(DEFAULTS_FILE), &g)?;
    let short: Vec<String> = f.skipped.iter().map(|k| if k.chars().count() > 40 { format!("{}…", k.chars().take(40).collect::<String>()) } else { k.clone() }).collect();
    report.push(format!("defaults {PROD_DOMAIN}: {} key(s) kept, {} skipped {short:?}", f.kept.len(), f.skipped.len()));

    let created = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let meta = json!({
        "created": created,
        "source": { "app_support": src_as, "vault": vault, "domain": PROD_DOMAIN },
        "vault_name": vault_name, "vault_files": files, "vault_md": md,
        "chats": chats_meta, "secrets": secrets, "secrets_skipped": skipped, "models": models,
        "defaults_kept": f.kept, "defaults_skipped": f.skipped,
    });
    g.write(&o.out.join(SNAPSHOT_META), serde_json::to_string_pretty(&meta).expect("json").as_bytes(), 0o644)?;
    Ok(report)
}

// ------------------------------------------------------------------------------------ install

pub struct InstallOpts {
    /// Snapshot directory written by [`snapshot`].
    pub from: PathBuf,
    /// Home receiving the dev data (`$HOME` for the owner's dev build, a temp home for live QA).
    pub home: PathBuf,
    /// Live QA: write [`QA_FAKE_KEY`] for every imported account instead of the real keys.
    pub fake_secrets: bool,
}

pub struct Installed {
    pub report: Vec<String>,
    /// The vault clone `sage.vault.path` must point at.
    pub vault: PathBuf,
}

/// Rebuilds `<home>/Library/Application Support/Sage RS` from a snapshot and adds missing model
/// clones to `<home>/Library/Caches/Sage RS/models`.
pub fn install(o: &InstallOpts) -> Result<Installed> {
    let mut report = Vec::new();
    let meta: Value = serde_json::from_slice(&std::fs::read(o.from.join(SNAPSHOT_META)).map_err(|e| format!("{}: {e}", o.from.display()))?)
        .map_err(|e| format!("snapshot.json: {e}"))?;
    let s = |k: &str| meta["source"][k].as_str().map(PathBuf::from).ok_or_else(|| format!("snapshot.json: no source.{k}"));
    let (src_vault, src_as) = (s("vault")?, s("app_support")?);
    let vault_name = meta["vault_name"].as_str().ok_or("snapshot.json: no vault_name")?.to_owned();
    let home = std::fs::canonicalize(&o.home).map_err(|e| format!("home {}: {e}", o.home.display()))?;
    let from = std::fs::canonicalize(&o.from).map_err(|e| format!("{}: {e}", o.from.display()))?;
    let dst_as = app_support(&home, DEV_DIR);
    let dst_caches = caches(&home, DEV_DIR);
    assert!(dst_as.ends_with("Application Support/Sage RS") && dst_caches.ends_with("Caches/Sage RS"));
    let g = Guard::new(
        vec![dst_as.clone(), dst_caches.clone()],
        vec![src_as, src_vault.clone(), app_support(&home, PROD_DIR), caches(&home, PROD_DOMAIN), from.clone()],
    );

    g.remove(&dst_as)?;
    g.mkdirs(&dst_as)?;
    let vault = dev_vault(&home, &vault_name);
    g.mkdirs(vault.parent().expect("parent"))?;
    g.clone_tree(&from.join("Vault").join(&vault_name), &vault)?;
    report.push(format!("vault: clone at {}", vault.display()));

    for rel in meta["models"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        let dst = dst_caches.join("models").join(rel);
        if dst.exists() {
            report.push(format!("model {rel}: already present, kept"));
            continue;
        }
        g.mkdirs(dst.parent().expect("parent"))?;
        g.clone_tree(&from.join("Caches/models").join(rel), &dst)?;
        report.push(format!("model {rel}: cloned"));
    }

    let chats = from.join("AppSupport/chats.json");
    if chats.is_file() {
        let bytes = std::fs::read(&chats).map_err(|e| format!("read {}: {e}", chats.display()))?;
        let out = match serde_json::from_slice::<Value>(&bytes) {
            Ok(mut v) => {
                let n = rewrite_vault_paths(&mut v, &src_vault.to_string_lossy(), &vault.to_string_lossy());
                report.push(format!("chats.json: {n} vault path(s) retargeted to the clone"));
                serde_json::to_vec(&v).expect("json")
            }
            Err(_) => {
                report.push("chats.json: not decodable, copied raw".into());
                bytes
            }
        };
        g.write(&dst_as.join("chats.json"), &out, 0o644)?;
    }

    let accounts: Vec<&str> = meta["secrets"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !accounts.is_empty() {
        let dir = dst_as.join("Secrets");
        g.mkdir_private(&dir)?;
        let fake_key = if o.fake_secrets { Some(kit_secrets::derive_key(&platform_uuid()?, DEV_SALT)) } else { None };
        for account in accounts {
            let name = secret_file_name(account);
            let data = match &fake_key {
                Some(k) => kit_secrets::seal(k, QA_FAKE_KEY.as_bytes()),
                None => std::fs::read(from.join("AppSupport/Secrets").join(&name)).map_err(|e| format!("read secret: {e}"))?,
            };
            g.write(&dir.join(&name), &data, 0o600)?;
            report.push(format!("secret {account}: {}", if o.fake_secrets { "QA placeholder key" } else { "installed (dev salt)" }));
        }
    }
    Ok(Installed { report, vault })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_match_the_app_flavor() {
        // The tool is not linked against sage-app (it would pull the whole app); its constants
        // must equal `sage_app::flavor`'s.
        let flavor = include_str!("../../../crates/sage-app/src/flavor.rs");
        for s in [PROD_SALT, DEV_SALT, PROD_DOMAIN, DEV_DOMAIN] {
            assert!(flavor.contains(&format!("\"{s}\"")), "{s} not in sage_app::flavor");
        }
        assert!(flavor.contains(&format!("dir_name: \"{PROD_DIR}\"")) && flavor.contains(&format!("dir_name: \"{DEV_DIR}\"")));
    }

    #[test]
    fn default_key_filter() {
        for k in ["sage.onboarded", "sage.model.llm", "sage.theme.accent", "sage.deepseek.model", "sage.whatsnew.version", "sage.sidebarWidth", "sage.language"] {
            assert!(keep_default_key(k), "{k}");
        }
        for k in [
            "sage.vault.bookmark", "sage.vault.path", "sage.git.remote", "sage.git.autosync", "sage.git.freq", "sage.update.lastcheck",
            "sage.update.pending.path", "sage.build", "sage.secret.deleted.sage.git.token", "NSWindow Frame SwiftUI.ModifiedContent",
            "NSOSPLastRootDirectory", "NSNavPanelExpandedSizeForOpenMode",
        ] {
            assert!(!keep_default_key(k), "{k}");
        }
    }

    #[test]
    fn chats_paths_are_retargeted_only_under_the_vault() {
        let mut v = json!([
            { "id": "A", "vaultPath": "/Users/o/space", "context": { "file": { "name": "n", "path": "/Users/o/space/Work/n.md" } },
              "messages": [{ "text": "/Users/o/space/x" }] },
            { "id": "B", "vaultPath": "/Users/o/spaceship", "context": { "folder": { "name": "f", "fileCount": 2, "path": "/Users/o/other/f" } } },
            { "id": "C", "context": { "vault": {} } }
        ]);
        assert_eq!(rewrite_vault_paths(&mut v, "/Users/o/space", "/tmp/h/V/space"), 2);
        assert_eq!(v[0]["vaultPath"], "/tmp/h/V/space");
        assert_eq!(v[0]["context"]["file"]["path"], "/tmp/h/V/space/Work/n.md");
        assert_eq!(v[0]["messages"][0]["text"], "/Users/o/space/x", "message text is never touched");
        assert_eq!(v[1]["vaultPath"], "/Users/o/spaceship");
        assert_eq!(v[1]["context"]["folder"]["path"], "/Users/o/other/f");
    }

    #[test]
    #[should_panic(expected = "overlaps the owner's data")]
    fn guard_refuses_roots_over_originals() {
        // An allowed root inside (or around) the owner's data is refused up front.
        Guard::new(vec!["/Users/o/Library/Application Support/Sage/x".into()], vec!["/Users/o/Library/Application Support/Sage".into()]);
    }

    #[test]
    #[should_panic(expected = "refusing to write outside")]
    fn guard_refuses_outside() {
        Guard::new(vec!["/tmp/x/out".into()], vec![]).check(Path::new("/tmp/x/other"));
    }

    #[test]
    #[should_panic(expected = "'..'")]
    fn guard_refuses_dotdot() {
        Guard::new(vec!["/tmp/x/out".into()], vec![]).check(Path::new("/tmp/x/out/../escape"));
    }

    /// Full snapshot → install round trip on a synthetic 1.x home (never the real data).
    #[test]
    fn snapshot_and_install_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let src_home = root.join("src-home");
        let src_as = app_support(&src_home, PROD_DIR);
        let vault = root.join("Notes/space");
        std::fs::create_dir_all(vault.join("Work")).unwrap();
        std::fs::write(vault.join("Work/a.md"), "# a").unwrap();
        std::fs::write(vault.join("b.md"), "b").unwrap();
        assert!(Command::new("git").arg("-C").arg(&vault).args(["init", "-q"]).status().unwrap().success());
        assert!(Command::new("git").arg("-C").arg(&vault).args(["remote", "add", "origin", "https://example.invalid/r.git"]).status().unwrap().success());
        let repo = src_as.join("models/llm/models/mlx-community/M");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("config.json"), "{}").unwrap();
        std::fs::write(repo.join("model.safetensors"), "w").unwrap();
        std::fs::create_dir_all(src_as.join("models/llm/models/mlx-community/Partial")).unwrap();
        let chats = json!([{ "id": "S", "title": "t", "context": { "file": { "name": "a", "path": format!("{}/Work/a.md", vault.display()) } },
            "messages": [], "updatedAt": 813179263.6, "vaultPath": vault }]);
        std::fs::write(src_as.join("chats.json"), serde_json::to_vec(&chats).unwrap()).unwrap();
        let uuid = kit_platform::hw::platform_uuid().expect("uuid");
        std::fs::create_dir_all(src_as.join("Secrets")).unwrap();
        let prod = kit_secrets::derive_key(&uuid, PROD_SALT);
        std::fs::write(src_as.join("Secrets").join(secret_file_name("sage.deepseek.key")), kit_secrets::seal(&prod, b"sk-real")).unwrap();
        std::fs::write(src_as.join("Secrets").join(secret_file_name("sage.git.token:/x")), kit_secrets::seal(&prod, b"ghp")).unwrap();
        let before = std::fs::read(src_as.join("chats.json")).unwrap();

        let out = root.join("lab.noindex/snap");
        let rep = snapshot(&SnapshotOpts { src_home: src_home.clone(), vault: Some(vault.clone()), out: out.clone() }).unwrap();
        assert!(rep.iter().any(|l| l.contains("1 git remote(s) removed")), "{rep:?}");
        assert!(rep.iter().any(|l| l.contains("Partial: incomplete")), "{rep:?}");
        assert_eq!(std::fs::read(src_as.join("chats.json")).unwrap(), before, "source untouched");
        let remotes = Command::new("git").arg("-C").arg(&vault).arg("remote").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&remotes.stdout).trim(), "origin", "original repo keeps its remote");
        let dev = kit_secrets::derive_key(&uuid, DEV_SALT);
        let sealed = std::fs::read(out.join("AppSupport/Secrets").join(secret_file_name("sage.deepseek.key"))).unwrap();
        assert_eq!(kit_secrets::open(&dev, &sealed).as_deref(), Some(&b"sk-real"[..]));
        assert!(kit_secrets::open(&prod, &sealed).is_none());
        assert!(!out.join("AppSupport/Secrets").join(secret_file_name("sage.git.token:/x")).exists());
        assert!(out.join(DEFAULTS_FILE).is_file());

        let home = root.join("qa-home");
        std::fs::create_dir_all(&home).unwrap();
        let inst = install(&InstallOpts { from: out.clone(), home: home.clone(), fake_secrets: true }).unwrap();
        assert_eq!(inst.vault, dev_vault(&home, "space"));
        assert!(inst.vault.join("Work/a.md").is_file());
        let v: Value = serde_json::from_slice(&std::fs::read(app_support(&home, DEV_DIR).join("chats.json")).unwrap()).unwrap();
        assert_eq!(v[0]["vaultPath"], inst.vault.to_string_lossy().as_ref());
        assert_eq!(v[0]["context"]["file"]["path"], format!("{}/Work/a.md", inst.vault.display()));
        assert_eq!(v[0]["updatedAt"], 813179263.6);
        let fake = std::fs::read(app_support(&home, DEV_DIR).join("Secrets").join(secret_file_name("sage.deepseek.key"))).unwrap();
        assert_eq!(kit_secrets::open(&dev, &fake).as_deref(), Some(QA_FAKE_KEY.as_bytes()));
        assert!(caches(&home, DEV_DIR).join("models/llm/mlx-community/M/model.safetensors").is_file());
        // Re-install keeps models, rebuilds Application Support.
        std::fs::write(inst.vault.join("dev-edit.md"), "x").unwrap();
        let again = install(&InstallOpts { from: out, home: home.clone(), fake_secrets: false }).unwrap();
        assert!(!again.vault.join("dev-edit.md").exists());
        assert!(again.report.iter().any(|l| l.contains("already present, kept")));
        let real = std::fs::read(app_support(&home, DEV_DIR).join("Secrets").join(secret_file_name("sage.deepseek.key"))).unwrap();
        assert_eq!(kit_secrets::open(&dev, &real).as_deref(), Some(&b"sk-real"[..]));
    }
}

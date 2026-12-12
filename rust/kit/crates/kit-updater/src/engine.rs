//! Networking + staging + quit-time install — port of `Services/Updater/Sources/UpdateEngine.swift`
//! (via ember-updater; feed, User-Agent, temp prefix and staging dir now come from [`UpdaterConfig`]).
//! The running bundle is NEVER modified in-process; the swap happens in a detached `/bin/sh`
//! helper after the app has exited ([`UpdateEngine::apply_on_quit`]).

use std::fs::File;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kit_platform::http::{self, CancelToken, Request};
use sha2::{Digest, Sha256};

use crate::config::UpdaterConfig;
use crate::logic::{UpdateChannel, UpdateError, UpdateLogic, UpdateProgress, UpdateRelease};

/// `/usr/bin/open` — relaunch through LaunchServices (`UpdateEngine.swift:94`).
pub const OPEN_BIN: &str = "/usr/bin/open";
const ACCEPT: &str = "application/vnd.github+json";

/// Feed + staging (the networking half of [`UpdaterConfig`]).
#[derive(Clone, Debug)]
pub struct UpdateEngine {
    feed_url: String,
    staging_dir: PathBuf,
    user_agent: String,
    temp_prefix: String,
}

impl UpdateEngine {
    /// Feed = [`UpdaterConfig::effective_feed_url`] (GitHub `/repos/<repo>/releases?per_page=20`
    /// unless overridden); the tag-notes URL is the feed URL without its query + `/tags/v<version>`.
    pub fn new(config: &UpdaterConfig) -> Self {
        Self {
            feed_url: config.effective_feed_url(),
            staging_dir: config.staging_dir.clone(),
            user_agent: config.user_agent.clone(),
            temp_prefix: config.temp_prefix.clone(),
        }
    }

    pub fn feed_url(&self) -> &str {
        &self.feed_url
    }

    pub fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    fn notes_url(&self, version: &str) -> String {
        let base = self.feed_url.split('?').next().unwrap_or(&self.feed_url).trim_end_matches('/');
        format!("{base}/tags/v{version}")
    }

    fn get(&self, url: &str, accept: bool) -> Result<http::Response, UpdateError> {
        let mut headers = Vec::new();
        if accept {
            headers.push(("Accept".to_string(), ACCEPT.to_string()));
        }
        headers.push(("User-Agent".to_string(), self.user_agent.clone()));
        let mut req = Request::get(url);
        req.headers = headers;
        http::send(req).map_err(|e| UpdateError::Network(format!("{e:?}")))
    }

    /// `UpdateEngine.swift:12-23`. Blocking; never call on the main thread.
    pub fn check_for_update(&self, current: &str, channel: UpdateChannel) -> Result<Option<UpdateRelease>, UpdateError> {
        let resp = self.get(&self.feed_url, true)?;
        if !(200..300).contains(&resp.status) {
            return Err(UpdateError::BadResponse);
        }
        let releases = UpdateLogic::decode_github_releases(&resp.body)?;
        Ok(UpdateLogic::pick_update(&releases, current, channel))
    }

    /// Release body of one tag; `None` on 404. `UpdateEngine.swift:27-37`.
    pub fn notes(&self, version: &str) -> Result<Option<String>, UpdateError> {
        let resp = self.get(&self.notes_url(version), true)?;
        if resp.status == 404 {
            return Ok(None);
        }
        if !(200..300).contains(&resp.status) {
            return Err(UpdateError::BadResponse);
        }
        #[derive(serde::Deserialize)]
        struct TagRelease {
            body: Option<String>,
        }
        Ok(serde_json::from_slice::<TagRelease>(&resp.body)?.body)
    }

    /// Sidecar (wins) → notes hash → download with progress → streaming SHA-256 compare.
    /// `UpdateEngine.swift:40-70`. The body streams straight into `$TMPDIR/<temp_prefix>-<UUID>.zip`
    /// (the only file a download ever creates, so a crash mid-download leaves at most that one,
    /// swept by [`Self::remove_stale_downloads`]). On success the verified zip is the caller's to
    /// delete once staged; on any error (checksum mismatch, I/O, cancel) it is already gone
    /// (PLAN §11; 1.x left it behind).
    pub fn download_and_verify(
        &self,
        release: &UpdateRelease,
        progress: &(dyn Fn(UpdateProgress) + Sync),
        cancel: &CancelToken,
    ) -> Result<PathBuf, UpdateError> {
        let mut expected = None;
        if let Some(sha_url) = &release.sha256_asset_url {
            let resp = self.get(sha_url, false)?;
            if !(200..300).contains(&resp.status) {
                return Err(UpdateError::BadResponse);
            }
            // `String(bytes:encoding:.utf8) ?? ""`
            let text = String::from_utf8(resp.body).unwrap_or_default();
            expected = UpdateLogic::sha256_from_notes(&text);
        }
        if expected.is_none() {
            expected = release.sha256.clone();
        }
        let expected = expected.ok_or(UpdateError::MissingChecksum)?;
        if cancel.is_cancelled() {
            return Err(UpdateError::Cancelled);
        }
        let dest = std::env::temp_dir().join(format!("{}-{}.zip", self.temp_prefix, uuid::Uuid::new_v4().to_string().to_uppercase()));
        let verified = self.download_to(&release.download_url, &dest, &expected, progress, cancel);
        if verified.is_err() {
            let _ = std::fs::remove_file(&dest);
        }
        verified.map(|()| dest)
    }

    fn download_to(
        &self,
        url: &str,
        dest: &Path,
        expected: &str,
        progress: &(dyn Fn(UpdateProgress) + Sync),
        cancel: &CancelToken,
    ) -> Result<(), UpdateError> {
        let headers = [("User-Agent".to_string(), self.user_agent.clone())];
        let on_bytes = |rec: u64, tot: Option<u64>| {
            // URLSession reports NSURLSessionTransferSizeUnknown (-1) when the length is unknown.
            progress(UpdateProgress { received: rec as i64, total: tot.map_or(-1, |t| t as i64) });
        };
        http::download_append(url, &headers, dest, None, &on_bytes, cancel).map_err(|e| match e {
            _ if cancel.is_cancelled() => UpdateError::Cancelled,
            // Swift's URLSessionDownloadTask finishes on any status and hashes the error body:
            // a 404/500 fails as checksumMismatch, exactly like 1.x.
            http::HttpError::Status(_) => UpdateError::ChecksumMismatch,
            e => UpdateError::Network(format!("{e:?}")),
        })?;
        if sha256_hex_of_file(dest)? != expected.to_lowercase() {
            return Err(UpdateError::ChecksumMismatch);
        }
        Ok(())
    }

    /// Deletes every `$TMPDIR/<temp_prefix>-<UUID>.zip` (1.x leftovers, a download cut short by a
    /// crash or a zip whose staging was interrupted). Call only while no download of this
    /// engine's app is in flight — [`crate::UpdaterService`] runs it at the start of each check.
    /// Returns how many files were removed.
    pub fn remove_stale_downloads(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return 0 };
        entries
            .flatten()
            .filter(|e| is_download_name(&e.file_name().to_string_lossy(), &self.temp_prefix))
            .filter(|e| std::fs::remove_file(e.path()).is_ok())
            .count()
    }

    /// Unzip into the staging dir, strip quarantine, return the `.app`. `UpdateEngine.swift:74-87`.
    pub fn stage(&self, zip: &Path) -> Result<PathBuf, UpdateError> {
        let staging = &self.staging_dir;
        let _ = std::fs::remove_dir_all(staging);
        std::fs::create_dir_all(staging)?;
        let (code, _, err) = run(&["/usr/bin/ditto", "-x", "-k", &zip.to_string_lossy(), &staging.to_string_lossy()]);
        if code != 0 {
            return Err(UpdateError::InstallFailed(format!("unzip: {err}")));
        }
        let app = std::fs::read_dir(staging)
            .map(|it| it.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "app")))
            .ok()
            .flatten()
            .ok_or(UpdateError::NoAppInArchive)?;
        let _ = run(&["/usr/bin/xattr", "-dr", "com.apple.quarantine", &app.to_string_lossy()]);
        Ok(app)
    }

    /// Arms the detached helper that waits for `pid` to exit, then swaps `dst` with `src`
    /// (`.new`/`.bak` + rollback), optionally relaunches, and removes the staging dir.
    /// `UpdateEngine.swift:91-121`. The helper runs in its own process group so it survives
    /// the app's exit and a terminal Ctrl-C (spec 08 §8.19).
    pub fn apply_on_quit(staged_app: &str, dest: &str, relaunch: bool) {
        spawn_swap_helper(&swap_script(staged_app, dest, std::process::id(), relaunch, OPEN_BIN), &[]);
    }
}

/// `<prefix>-<UUID>.zip` with an uppercase hyphenated UUID (Swift `UUID().uuidString`, ours too) —
/// nothing else in `$TMPDIR`, not even `<prefix>-<other>-<UUID>.zip` of a longer prefix.
fn is_download_name(name: &str, prefix: &str) -> bool {
    let Some(uuid) = name.strip_prefix(prefix).and_then(|r| r.strip_prefix('-')).and_then(|r| r.strip_suffix(".zip")) else {
        return false;
    };
    uuid.len() == 36
        && uuid.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_digit() || ('A'..='F').contains(&c) })
}

/// The exact 1.7.1 helper script; `opener` is `/usr/bin/open` in the app.
pub fn swap_script(src: &str, dst: &str, pid: u32, relaunch: bool, opener: &str) -> String {
    let staging_parent = Path::new(src).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let open_line = if relaunch { format!("{opener} \"{dst}\"") } else { String::new() };
    format!(
        "DST=\"{dst}\"; NEW=\"$DST.new\"; BAK=\"$DST.bak\"
while kill -0 {pid} 2>/dev/null; do sleep 0.2; done
sleep 0.3
rm -rf \"$NEW\" \"$BAK\"
if /usr/bin/ditto \"{src}\" \"$NEW\"; then
    /usr/bin/xattr -dr com.apple.quarantine \"$NEW\" 2>/dev/null
    trap 'if [ ! -d \"$DST\" ] && [ -d \"$BAK\" ]; then mv \"$BAK\" \"$DST\"; fi' EXIT INT TERM HUP
    if [ -d \"$DST\" ]; then mv \"$DST\" \"$BAK\" || exit 1; fi
    if mv \"$NEW\" \"$DST\"; then
        trap - EXIT INT TERM HUP
        rm -rf \"$BAK\"
        {open_line}
    else
        rm -rf \"$DST\"; [ -d \"$BAK\" ] && mv \"$BAK\" \"$DST\"
        trap - EXIT INT TERM HUP
    fi
else
    rm -rf \"$NEW\"
fi
rm -rf \"{staging_parent}\""
    )
}

/// `/bin/sh -c <script>`, not waited on, own process group. `env` adds variables (tests).
pub fn spawn_swap_helper(script: &str, env: &[(&str, &str)]) {
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(script).stdin(Stdio::null()).process_group(0);
    for (k, v) in env {
        cmd.env(k, v);
    }
    // `try? task.run()`; the Child handle is dropped without waiting (launchd reaps it).
    let _ = cmd.spawn();
}

/// `/private/var/folders/…` or `…/AppTranslocation/…` → refuse. Input must already be
/// symlink-resolved (see [`crate::resolving_symlinks_in_path`]). `UpdaterService.swift:208-212`.
///
/// Port addition (safety): also refuse unless the path is a `.app` bundle whose
/// `CFBundleIdentifier` equals `bundle_id` ([`UpdaterConfig::bundle_id`]) — an unbundled
/// `cargo run` binary in `target/` or another app's bundle is never swapped. Real installs always pass.
pub fn install_destination_for(resolved_bundle: &str, bundle_id: &str) -> Option<String> {
    if resolved_bundle.starts_with("/private/var/folders/") || resolved_bundle.contains("/AppTranslocation/") {
        return None;
    }
    if !resolved_bundle.ends_with(".app") {
        return None;
    }
    if bundle_identifier(resolved_bundle).as_deref() != Some(bundle_id) {
        return None;
    }
    Some(resolved_bundle.to_string())
}

/// `CFBundleIdentifier` read fresh from `<bundle>/Contents/Info.plist` (XML or binary plist).
pub fn bundle_identifier(bundle: &str) -> Option<String> {
    use objc2_foundation::{NSDictionary, NSString, NSURL};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&format!("{bundle}/Contents/Info.plist")));
    // SAFETY: plain property-list read; values are only downcast-checked below.
    let dict = unsafe { NSDictionary::<NSString, objc2::runtime::AnyObject>::dictionaryWithContentsOfURL_error(&url) }.ok()?;
    let id = dict.objectForKey(&NSString::from_str("CFBundleIdentifier"))?;
    id.downcast::<NSString>().ok().map(|s| s.to_string())
}

/// Repairs an interrupted swap: bundle present → drop `.bak`/`.new`; missing but `.bak`
/// present → restore it. `UpdaterService.swift:217-227`.
pub fn self_heal_at(resolved_bundle: &str) {
    let app = Path::new(resolved_bundle);
    let bak = PathBuf::from(format!("{resolved_bundle}.bak"));
    let new = PathBuf::from(format!("{resolved_bundle}.new"));
    if app.exists() {
        remove_item(&bak);
        remove_item(&new);
    } else if bak.exists() {
        let _ = std::fs::rename(&bak, app);
        remove_item(&new);
    }
}

fn remove_item(p: &Path) {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => {
            let _ = std::fs::remove_dir_all(p);
        }
        Ok(_) => {
            let _ = std::fs::remove_file(p);
        }
        Err(_) => {}
    }
}

fn run(argv: &[&str]) -> (i32, String, String) {
    match Command::new(argv[0]).args(&argv[1..]).stdin(Stdio::null()).output() {
        Ok(o) => (
            o.status.code().unwrap_or(-1),
            String::from_utf8(o.stdout).unwrap_or_default(),
            String::from_utf8(o.stderr).unwrap_or_default(),
        ),
        Err(e) => (-1, String::new(), e.to_string()),
    }
}

/// Lowercase hex SHA-256, streamed in 1 MiB chunks.
pub fn sha256_hex_of_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "3EBF48E7-0A1B-4C2D-9E8F-0123456789AB";

    #[test]
    fn download_names() {
        assert!(is_download_name(&format!("sage-update-{UUID}.zip"), "sage-update"));
        // 1.x / ours are uppercase; anything else is not ours
        assert!(!is_download_name(&format!("sage-update-{}.zip", UUID.to_lowercase()), "sage-update"));
        assert!(!is_download_name(&format!("sage-update-parity-1-x-{UUID}.zip"), "sage-update"), "longer prefix");
        assert!(!is_download_name(&format!("sage-update-{UUID}.zip.part"), "sage-update"));
        assert!(!is_download_name(&format!("sage-update-{UUID}"), "sage-update"));
        assert!(!is_download_name(&format!("sage-update{UUID}.zip"), "sage-update"));
        assert!(!is_download_name(&format!("sage-update-{}.zip", UUID.replace('-', "_")), "sage-update"));
        assert!(!is_download_name("sage-update-.zip", "sage-update"));
    }

    #[test]
    fn remove_stale_downloads_only_touches_own_zips() {
        let prefix = format!("kit-updater-unit-{}", std::process::id());
        let engine = UpdateEngine {
            feed_url: String::new(),
            staging_dir: PathBuf::new(),
            user_agent: String::new(),
            temp_prefix: prefix.clone(),
        };
        let tmp = std::env::temp_dir();
        let ours = [tmp.join(format!("{prefix}-{UUID}.zip")), tmp.join(format!("{prefix}-{}.zip", UUID.replace("3EBF", "0000")))];
        let foreign = [tmp.join(format!("{prefix}-other-{UUID}.zip")), tmp.join(format!("{prefix}-{UUID}.txt"))];
        for p in ours.iter().chain(&foreign) {
            std::fs::write(p, b"x").unwrap();
        }
        let removed = engine.remove_stale_downloads();
        let survivors: Vec<bool> = foreign.iter().map(|p| p.exists()).collect();
        for p in &foreign {
            let _ = std::fs::remove_file(p);
        }
        assert_eq!(removed, 2);
        assert!(ours.iter().all(|p| !p.exists()));
        assert_eq!(survivors, [true, true]);
        assert_eq!(engine.remove_stale_downloads(), 0);
    }
}

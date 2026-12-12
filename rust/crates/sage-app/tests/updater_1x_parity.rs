//! Port of Sage 1.1.0 `UpdateServiceTests.swift` (3) and `UpdaterViewModelTests.swift` (17) onto the 2.0 updater
//! (kit-updater with `sage_app::updater`'s Sage config). The Swift VM tests used a mock service; here the real
//! engine talks to a local fake GitHub feed on 127.0.0.1, defaults live in memory, the running bundle is a fake
//! `Sage.app` in a temp sandbox, and the swap helper is recorded instead of spawned. Deviations from 1.x are named
//! where a test differs (PORTING_NOTES.md).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use kit_updater::{UpdateEngine, UpdaterConfig, UpdaterHost, UpdaterPhase, UpdaterService, UpdaterTimings};
use sage_app::flavor::{PROD_FLAVOR, PROD_IDENTITY};
use sage_app::updater;
use sage_core::localization::{self, AppLanguage, Key};

const FEED_PATH: &str = "/repos/kslive/sage/releases?per_page=20";
const NOTES_PATH: &str = "/repos/kslive/sage/releases/tags/v";

// ---------- fake GitHub (answers only the Sage-Updater User-Agent) ----------

/// path → (status, body).
type Routes = Arc<Mutex<HashMap<String, (u16, Vec<u8>)>>>;

#[derive(Clone, Default)]
struct Server {
    base: String,
    routes: Routes,
    hits: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Server { base: format!("http://{}", listener.local_addr().unwrap()), ..Default::default() };
        let srv = s.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let srv = srv.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    if reader.read_line(&mut line).is_err() {
                        return;
                    }
                    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut ua = String::new();
                    loop {
                        let mut h = String::new();
                        if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                        if h.to_ascii_lowercase().starts_with("user-agent:") {
                            ua = h[11..].trim().to_string();
                        }
                    }
                    srv.hits.lock().unwrap().push(path.clone());
                    let (status, body) = if ua != updater::USER_AGENT {
                        (400, b"bad UA".to_vec())
                    } else {
                        srv.routes.lock().unwrap().get(&path).cloned().unwrap_or((404, b"{}".to_vec()))
                    };
                    let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                });
            }
        });
        s
    }

    fn route(&self, path: &str, status: u16, body: Vec<u8>) {
        self.routes.lock().unwrap().insert(path.into(), (status, body));
    }

    fn hits(&self, path: &str) -> usize {
        self.hits.lock().unwrap().iter().filter(|p| p.as_str() == path).count()
    }
}

// ---------- sandbox + host ----------

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(name: &str) -> Sandbox {
        let d = std::env::temp_dir().join(format!("sage-updater-parity-{name}-{}.noindex", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Sandbox(PathBuf::from(kit_updater::resolving_symlinks_in_path(&d.to_string_lossy())))
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_app(dir: &Path, name: &str, version: &str) -> PathBuf {
    let app = dir.join(format!("{name}.app"));
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(
        app.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string><key>CFBundleIdentifier</key><string>com.sage.app</string></dict></plist>"
        ),
    )
    .unwrap();
    app
}

fn make_zip(dir: &Path, name: &str, version: &str) -> PathBuf {
    let app = make_app(&dir.join(format!("src-{version}")), name, version);
    let zip = dir.join(format!("Sage-{version}.zip"));
    let st = Command::new("/usr/bin/ditto").args(["-c", "-k", "--sequesterRsrc", "--keepParent"]).arg(&app).arg(&zip).status().unwrap();
    assert!(st.success());
    zip
}

#[derive(Default)]
struct Prefs {
    bools: HashMap<String, bool>,
    strings: HashMap<String, String>,
    dates: HashMap<String, SystemTime>,
}

struct Host {
    bundle: String,
    version: String,
    prefs: Mutex<Prefs>,
    armed: Mutex<Vec<(String, String, bool)>>,
    terminated: Mutex<bool>,
    notified: Mutex<usize>,
}

impl UpdaterHost for Host {
    fn bool(&self, key: &str) -> Option<bool> {
        self.prefs.lock().unwrap().bools.get(key).copied()
    }
    fn set_bool(&self, key: &str, v: bool) {
        self.prefs.lock().unwrap().bools.insert(key.into(), v);
    }
    fn string(&self, key: &str) -> Option<String> {
        self.prefs.lock().unwrap().strings.get(key).cloned()
    }
    fn set_string(&self, key: &str, v: &str) {
        self.prefs.lock().unwrap().strings.insert(key.into(), v.into());
    }
    fn date(&self, key: &str) -> Option<SystemTime> {
        self.prefs.lock().unwrap().dates.get(key).copied()
    }
    fn set_date(&self, key: &str, v: SystemTime) {
        self.prefs.lock().unwrap().dates.insert(key.into(), v);
    }
    fn remove(&self, key: &str) {
        let mut p = self.prefs.lock().unwrap();
        p.bools.remove(key);
        p.strings.remove(key);
        p.dates.remove(key);
    }
    fn resolved_bundle_path(&self) -> String {
        self.bundle.clone()
    }
    fn current_version(&self) -> String {
        self.version.clone()
    }
    fn notify(&self, _title: &str, _body: &str) {
        *self.notified.lock().unwrap() += 1;
    }
    fn localized(&self, key: &str) -> String {
        updater::localize(key)
    }
    fn terminate(&self) {
        *self.terminated.lock().unwrap() = true;
    }
    fn apply_on_quit(&self, staged_app: &str, dest: &str, relaunch: bool) {
        self.armed.lock().unwrap().push((staged_app.into(), dest.into(), relaunch));
    }
}

struct Rig {
    sandbox: Sandbox,
    server: Server,
    host: Arc<Host>,
    config: UpdaterConfig,
}

const CURRENT: &str = "2.0.0";
const NEXT: &str = "2.0.1";

fn rig(name: &str) -> Rig {
    sage_core::test_support::install_identity();
    localization::set_language(AppLanguage::En);
    let sandbox = Sandbox::new(name);
    let server = Server::start();
    let bundle = make_app(&sandbox.0.join("Applications"), "Sage", CURRENT);
    let mut config = updater::config(&PROD_IDENTITY, &PROD_FLAVOR, Some(format!("{}{FEED_PATH}", server.base))).unwrap();
    // Never the real `<AS>/Sage/PendingUpdate` or the user's `$TMPDIR/sage-update-*` files.
    config.staging_dir = sandbox.0.join("AS/Sage/PendingUpdate");
    // Per test: a Drop of one rig must not delete another (parallel) test's in-flight download.
    config.temp_prefix = format!("sage-update-parity-{}-{name}", std::process::id());
    let host = Arc::new(Host {
        bundle: bundle.to_string_lossy().into_owned(),
        version: CURRENT.into(),
        prefs: Mutex::default(),
        armed: Mutex::default(),
        terminated: Mutex::new(false),
        notified: Mutex::new(0),
    });
    Rig { sandbox, server, host, config }
}

impl Rig {
    /// Feed: `NEXT` with a zip + sidecar (`sha` overrides the advertised hash), plus the current release.
    fn publish(&self, sha: Option<&str>) {
        let zip = make_zip(&self.sandbox.0, "Sage", NEXT);
        let bytes = std::fs::read(&zip).unwrap();
        let real = kit_updater::engine::sha256_hex_of_file(&zip).unwrap();
        let sha = sha.unwrap_or(&real).to_string();
        let b = &self.server.base;
        let feed = format!(
            r#"[{{"tag_name":"v{NEXT}","body":"Notes\n---\nSHA256: {sha}","prerelease":false,"published_at":"2026-12-01T10:00:00Z",
                 "assets":[{{"name":"Sage-{NEXT}.zip","browser_download_url":"{b}/dl/Sage-{NEXT}.zip","size":{n}}},
                           {{"name":"Sage-{NEXT}.zip.sha256","browser_download_url":"{b}/dl/Sage-{NEXT}.zip.sha256","size":65}}]}},
                {{"tag_name":"v{CURRENT}","body":"SHA256: {h}","prerelease":false,"published_at":null,
                 "assets":[{{"name":"Sage-{CURRENT}.zip","browser_download_url":"{b}/old.zip","size":1}}]}}]"#,
            n = bytes.len(),
            h = "a".repeat(64)
        );
        self.server.route(FEED_PATH, 200, feed.into_bytes());
        self.server.route(&format!("/dl/Sage-{NEXT}.zip"), 200, bytes);
        self.server.route(&format!("/dl/Sage-{NEXT}.zip.sha256"), 200, format!("{sha}\n").into_bytes());
    }

    fn service(&self) -> UpdaterService {
        // 1.x cadence; the launch check is pushed out of the way (the 1.x VM tests had no launch check).
        let t = UpdaterTimings { cold_launch_delay: Duration::from_secs(3600), ..updater::timings() };
        UpdaterService::new(self.host.clone(), self.config.clone(), t, Arc::new(|_| {}))
    }

    fn key(&self, f: impl Fn(&kit_updater::UpdaterKeys) -> &String) -> String {
        f(&self.config.keys).clone()
    }

    /// `$TMPDIR/<temp_prefix>-*` (this rig's downloads).
    fn temp_zips(&self) -> Vec<String> {
        let prefix = format!("{}-", self.config.temp_prefix);
        let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else { return Vec::new() };
        rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(&prefix)).collect()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // PLAN §11: the engine deletes its `$TMPDIR/<temp_prefix>-<UUID>.zip` after staging or a failure; a test
        // cut short (panic, cancelled download) may still leave one — remove ours.
        for name in self.temp_zips() {
            let _ = std::fs::remove_file(std::env::temp_dir().join(name));
        }
    }
}

fn wait_until(mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(15) {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

fn failed_with(phase: &UpdaterPhase, key: Key) -> bool {
    *phase == UpdaterPhase::Failed(localization::tr(AppLanguage::En, key).to_owned())
}

// ---------- UpdateServiceTests.swift ----------

#[test]
fn stage_extracts_app_from_zip() {
    let r = rig("stage");
    let zip = make_zip(&r.sandbox.0, "Foo", "9.9.9");
    let staged = UpdateEngine::new(&r.config).stage(&zip).unwrap();
    assert_eq!(staged.extension().unwrap(), "app");
    assert!(staged.join("Contents/Info.plist").is_file());
    assert!(staged.starts_with(&r.config.staging_dir));
}

#[test]
fn apply_pending_clears_keys_and_arms_when_path_exists() {
    let r = rig("pending");
    let staged = make_app(&r.config.staging_dir, "Sage", NEXT);
    r.host.set_string(&r.key(|k| &k.pending_path), staged.to_str().unwrap());
    r.host.set_string(&r.key(|k| &k.pending_version), NEXT);
    UpdaterService::apply_pending_on_quit(r.host.as_ref(), &r.config);
    assert_eq!(*r.host.armed.lock().unwrap(), [(staged.to_string_lossy().into_owned(), r.host.bundle.clone(), false)]);
    assert!(r.host.string(&r.key(|k| &k.pending_path)).is_none());
    assert!(r.host.string(&r.key(|k| &k.pending_version)).is_none());
}

#[test]
fn apply_pending_no_op_when_path_missing() {
    let r = rig("pending-missing");
    r.host.set_string(&r.key(|k| &k.pending_path), "/definitely/not/here.app");
    r.host.set_string(&r.key(|k| &k.pending_version), NEXT);
    UpdaterService::apply_pending_on_quit(r.host.as_ref(), &r.config);
    assert!(r.host.armed.lock().unwrap().is_empty());
    assert_eq!(r.host.string(&r.key(|k| &k.pending_version)).as_deref(), Some(NEXT), "keys untouched");
}

// ---------- UpdaterViewModelTests.swift ----------

#[test]
fn check_now_available() {
    let r = rig("available");
    r.publish(None);
    r.host.set_bool(&r.key(|k| &k.auto_update), false);
    let svc = r.service();
    svc.check_now();
    assert!(wait_until(|| matches!(&svc.phase(), UpdaterPhase::Available(x) if x.version == NEXT)), "{:?}", svc.phase());
    assert!(svc.last_check().is_some());
    assert_eq!(*r.host.notified.lock().unwrap(), 0, "Sage never posts notifications (toasts only)");
}

#[test]
fn check_now_up_to_date() {
    let r = rig("uptodate");
    r.server.route(FEED_PATH, 200, b"[]".to_vec());
    let svc = r.service();
    svc.check_now();
    assert!(wait_until(|| matches!(svc.phase(), UpdaterPhase::UpToDate(_))), "{:?}", svc.phase());
}

#[test]
fn check_error_localized() {
    let r = rig("bad-response");
    r.server.route(FEED_PATH, 500, b"oops".to_vec());
    let svc = r.service();
    svc.check_now();
    assert!(wait_until(|| failed_with(&svc.phase(), Key::SettingsUpdateErrNetwork)), "{:?}", svc.phase());
}

#[test]
fn generic_error_maps_to_network() {
    let r = rig("offline");
    let mut config = r.config.clone();
    config.feed_url = Some(format!("http://127.0.0.1:9{FEED_PATH}"));
    let svc = UpdaterService::new(
        r.host.clone(),
        config,
        UpdaterTimings { cold_launch_delay: Duration::from_secs(3600), ..updater::timings() },
        Arc::new(|_| {}),
    );
    svc.check_now();
    assert!(wait_until(|| failed_with(&svc.phase(), Key::SettingsUpdateErrNetwork)), "{:?}", svc.phase());
}

#[test]
fn full_download_flow_persists_pending() {
    let r = rig("full");
    r.publish(None);
    r.host.set_bool(&r.key(|k| &k.auto_update), false);
    let svc = r.service();
    svc.check_now();
    assert!(wait_until(|| matches!(svc.phase(), UpdaterPhase::Available(_))));
    svc.update();
    assert!(wait_until(|| matches!(&svc.phase(), UpdaterPhase::ReadyToInstall(x) if x.version == NEXT)), "{:?}", svc.phase());
    assert_eq!(r.host.string(&r.key(|k| &k.pending_version)).as_deref(), Some(NEXT));
    let staged = r.host.string(&r.key(|k| &k.pending_path)).unwrap();
    assert!(Path::new(&staged).join("Contents/Info.plist").is_file());
    assert!(Path::new(&staged).starts_with(&r.config.staging_dir));
    // Settings › Updates «Загрузка · X из Y МБ»: the release and honest byte counts (1.x `pendingRelease`).
    assert_eq!(svc.pending_release().map(|p| p.version).as_deref(), Some(NEXT));
    let p = svc.download_progress().expect("download progress");
    assert!(p.total > 0 && p.received == p.total, "{p:?}");
    // PLAN §11 (deliberate fix): the staged zip is deleted; 1.x left it in $TMPDIR.
    assert_eq!(r.temp_zips(), Vec::<String>::new());
}

/// 1.x: a stream that ended without `.finished` → `downloadIncomplete`. The 2.x engine hashes whatever arrived
/// (non-2xx included, specs/03 §2 #15): a missing zip surfaces as the checksum error, and nothing is left in $TMPDIR.
#[test]
fn download_failure_surfaces_as_checksum_error() {
    let r = rig("incomplete");
    r.publish(None);
    r.server.route(&format!("/dl/Sage-{NEXT}.zip"), 404, b"gone".to_vec());
    r.host.set_bool(&r.key(|k| &k.auto_update), false);
    let svc = r.service();
    svc.check_now();
    assert!(wait_until(|| matches!(svc.phase(), UpdaterPhase::Available(_))));
    svc.update();
    assert!(wait_until(|| failed_with(&svc.phase(), Key::SettingsUpdateErrChecksum)), "{:?}", svc.phase());
    assert!(r.host.string(&r.key(|k| &k.pending_version)).is_none());
    assert_eq!(r.temp_zips(), Vec::<String>::new());
}

#[test]
fn download_checksum_error_localized() {
    let r = rig("checksum");
    r.publish(Some(&"b".repeat(64)));
    r.host.set_bool(&r.key(|k| &k.auto_update), false);
    let svc = r.service();
    svc.check_now();
    assert!(wait_until(|| matches!(svc.phase(), UpdaterPhase::Available(_))));
    svc.update();
    assert!(wait_until(|| failed_with(&svc.phase(), Key::SettingsUpdateErrChecksum)), "{:?}", svc.phase());
    // PLAN §11: a failed checksum deletes the zip at once (1.x left it behind).
    assert_eq!(r.temp_zips(), Vec::<String>::new());
}

#[test]
fn throttle_skips_recent() {
    let r = rig("throttle-recent");
    r.publish(None);
    // 5 h ago: inside Sage's 6 h throttle (Ember's 30 min would have checked).
    r.host.set_date(&r.key(|k| &k.last_check), SystemTime::now() - Duration::from_secs(5 * 3600));
    let svc = r.service();
    svc.check_in_background();
    svc.did_become_active();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.server.hits(FEED_PATH), 0, "recent check → background check skipped");
}

#[test]
fn check_now_ignores_throttle() {
    let r = rig("throttle-now");
    r.publish(None);
    r.host.set_date(&r.key(|k| &k.last_check), SystemTime::now());
    let svc = r.service();
    svc.check_now();
    assert!(wait_until(|| r.server.hits(FEED_PATH) == 1));
}

#[test]
fn throttle_allows_old() {
    let r = rig("throttle-old");
    r.publish(None);
    r.host.set_bool(&r.key(|k| &k.auto_update), false);
    r.host.set_date(&r.key(|k| &k.last_check), SystemTime::now() - Duration::from_secs(7 * 3600));
    let svc = r.service();
    svc.check_in_background();
    assert!(wait_until(|| r.server.hits(FEED_PATH) == 1));
}

#[test]
fn already_staged_skips_download() {
    let r = rig("staged");
    r.publish(None);
    let staged = make_app(&r.config.staging_dir, "Sage", NEXT);
    r.host.set_string(&r.key(|k| &k.pending_version), NEXT);
    r.host.set_string(&r.key(|k| &k.pending_path), staged.to_str().unwrap());
    let svc = r.service();
    svc.check_now();
    assert!(wait_until(|| matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_))), "{:?}", svc.phase());
    assert_eq!(r.server.hits(&format!("/dl/Sage-{NEXT}.zip")), 0, "already staged → no re-download");
    assert_eq!(svc.pending_release().map(|p| p.version).as_deref(), Some(NEXT));
    assert!(svc.download_progress().is_none());
}

#[test]
fn prepare_update_for_restart() {
    let r = rig("restart");
    let staged = make_app(&r.config.staging_dir, "Sage", NEXT);
    r.host.set_string(&r.key(|k| &k.pending_version), NEXT);
    r.host.set_string(&r.key(|k| &k.pending_path), staged.to_str().unwrap());
    let svc = r.service();
    svc.restart();
    assert!(r.host.string(&r.key(|k| &k.pending_version)).is_none());
    assert!(r.host.string(&r.key(|k| &k.pending_path)).is_none());
    assert_eq!(*r.host.armed.lock().unwrap(), [(staged.to_string_lossy().into_owned(), r.host.bundle.clone(), true)]);
    assert!(*r.host.terminated.lock().unwrap());
}

#[test]
fn prepare_update_for_restart_nothing_staged() {
    let r = rig("restart-none");
    let svc = r.service();
    svc.restart();
    assert!(r.host.armed.lock().unwrap().is_empty());
    assert!(!*r.host.terminated.lock().unwrap());
}

/// 2.0.0 → 2.0.1: the release body of the running version once, then never again.
#[test]
fn whats_new_shown_once_per_version() {
    let mut r = rig("whatsnew");
    Arc::get_mut(&mut r.host).unwrap().version = NEXT.into();
    r.host.set_bool(&r.key(|k| &k.onboarded), true);
    r.host.set_string(&r.key(|k| &k.last_announced), CURRENT);
    r.server.route(&format!("{NOTES_PATH}{NEXT}"), 200, br#"{"body":"**Sage** synthetic notes"}"#.to_vec());
    let svc = r.service();
    assert!(wait_until(|| svc.whats_new().is_some()));
    let wn = svc.whats_new().unwrap();
    assert_eq!((wn.version.as_str(), wn.showcase, wn.body.as_str()), (NEXT, false, "**Sage** synthetic notes"));
    svc.dismiss_whats_new();
    assert!(svc.whats_new().is_none());
    assert_eq!(r.host.string(&r.key(|k| &k.last_announced)).as_deref(), Some(NEXT));
    let svc2 = r.service();
    std::thread::sleep(Duration::from_millis(300));
    assert!(svc2.whats_new().is_none(), "same version: not shown again");
    assert_eq!(r.server.hits(&format!("{NOTES_PATH}{NEXT}")), 1);
}

#[test]
fn whats_new_empty_notes_marks_without_showing() {
    let mut r = rig("whatsnew-empty");
    Arc::get_mut(&mut r.host).unwrap().version = NEXT.into();
    r.host.set_bool(&r.key(|k| &k.onboarded), true);
    r.host.set_string(&r.key(|k| &k.last_announced), CURRENT);
    r.server.route(&format!("{NOTES_PATH}{NEXT}"), 200, br#"{"body":"   \n  "}"#.to_vec());
    let svc = r.service();
    assert!(wait_until(|| r.host.string(&r.key(|k| &k.last_announced)).as_deref() == Some(NEXT)));
    assert!(svc.whats_new().is_none());
}

#[test]
fn whats_new_network_error_retries_next_launch() {
    let mut r = rig("whatsnew-retry");
    Arc::get_mut(&mut r.host).unwrap().version = NEXT.into();
    r.host.set_bool(&r.key(|k| &k.onboarded), true);
    r.host.set_string(&r.key(|k| &k.last_announced), CURRENT);
    let path = format!("{NOTES_PATH}{NEXT}");
    r.server.route(&path, 503, b"down".to_vec());
    let svc = r.service();
    assert!(wait_until(|| r.server.hits(&path) == 1));
    std::thread::sleep(Duration::from_millis(200));
    assert!(svc.whats_new().is_none());
    assert_eq!(r.host.string(&r.key(|k| &k.last_announced)).as_deref(), Some(CURRENT), "not marked");
    r.server.route(&path, 200, br#"{"body":"notes"}"#.to_vec());
    let svc2 = r.service();
    assert!(wait_until(|| svc2.whats_new().is_some()));
}

/// 1.x → 2.0: the built-in showcase (no network), never on a fresh install.
#[test]
fn showcase_after_1x_never_on_fresh_install() {
    let r = rig("showcase");
    r.host.set_bool(&r.key(|k| &k.onboarded), true);
    r.host.set_string(&r.key(|k| &k.last_announced), "1.1.0");
    let svc = r.service();
    assert!(wait_until(|| svc.whats_new().is_some_and(|w| w.showcase && w.version == CURRENT)));
    assert_eq!(r.server.hits(&format!("{NOTES_PATH}{CURRENT}")), 0);

    let fresh = rig("showcase-fresh");
    let svc = fresh.service();
    assert!(wait_until(|| fresh.host.string(&fresh.key(|k| &k.last_announced)).as_deref() == Some(CURRENT)));
    assert!(svc.whats_new().is_none());
}

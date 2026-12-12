//! Sandboxed end-to-end OTA: local fake GitHub feed (HTTP on 127.0.0.1), dummy `.app` bundles
//! in the system temp dir, in-memory defaults. Never touches /Applications or a real defaults domain.
//! Every sandbox and the zips the engine downloads for it are removed when the test ends.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use kit_updater::engine::{self, sha256_hex_of_file, spawn_swap_helper, swap_script};
use kit_updater::{
    UpdateEngine, UpdaterConfig, UpdaterEvent, UpdaterHost, UpdaterKeys, UpdaterPhase, UpdaterService, UpdaterTimings, WhatsNew,
};

/// Test app identity: no shipped app uses any of these.
const REPO: &str = "kit/test-app";
const FEED_PATH: &str = "/repos/kit/test-app/releases?per_page=20";
const USER_AGENT: &str = "KitTest-Updater";
const BUNDLE_ID: &str = "dev.kslive.kit.updater-tests";
const APP: &str = "KitTestApp";
const TEMP_PREFIX: &str = "kit-updater-e2e";

fn keys() -> UpdaterKeys {
    UpdaterKeys::with_prefix("kit-test")
}

/// `temp_prefix` is the sandbox's own, so its downloaded zips are removed with it.
fn config(base: &str, sandbox: &Sandbox, staging: &Path) -> UpdaterConfig {
    config_with_prefix(base, &sandbox.temp_prefix, staging)
}

fn config_with_prefix(base: &str, temp_prefix: &str, staging: &Path) -> UpdaterConfig {
    UpdaterConfig {
        repo: REPO.into(),
        user_agent: USER_AGENT.into(),
        keys: keys(),
        temp_prefix: temp_prefix.into(),
        app_name: APP.into(),
        notify_available: true,
        staging_dir: staging.to_path_buf(),
        bundle_id: BUNDLE_ID.into(),
        feed_url: Some(format!("{base}{FEED_PATH}")),
    }
}

// ---------- fake feed ----------

type Routes = Arc<Mutex<HashMap<String, (u16, Vec<u8>)>>>;

/// Route status meaning "200, announce 4× the body, send the body, then hang" (a download that
/// never finishes).
const STALL: u16 = 1;

fn serve() -> (String, Routes) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes: Routes = Arc::default();
    let r = routes.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let r = r.clone();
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
                let (status, body) = if ua != USER_AGENT {
                    (400, b"bad UA".to_vec())
                } else {
                    r.lock().unwrap().get(&path).cloned().unwrap_or((404, b"{}".to_vec()))
                };
                if status == STALL {
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len() * 4);
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                    let _ = stream.flush();
                    std::thread::sleep(Duration::from_secs(120));
                    return;
                }
                let head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            });
        }
    });
    (base, routes)
}

// ---------- sandbox ----------

/// Sandboxes live in the system temp dir, which Spotlight does not index (fake `.app` bundles
/// under the cargo target dir get indexed and registered with LaunchServices). A sandbox is
/// removed on drop (also when the test panics) together with any engine download for it
/// (`$TMPDIR/<temp_prefix>-<UUID>.zip`, normally already deleted by the engine/service — a test
/// that panics mid-run may leave one); sandboxes of killed test processes are swept on the next run.
struct Sandbox {
    dir: PathBuf,
    /// `kit-updater-e2e-<name>-<pid>`.
    temp_prefix: String,
}

impl Deref for Sandbox {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
        let zip_prefix = format!("{}-", self.temp_prefix);
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&zip_prefix) && name.ends_with(".zip") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

fn sandbox(name: &str) -> Sandbox {
    let tmp = std::env::temp_dir();
    sweep_dead_sandboxes(&tmp);
    let d = tmp.join(format!("updater-e2e-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // canonical (no /private strip) so assertions compare equal to resolved paths
    Sandbox {
        dir: PathBuf::from(kit_updater::resolving_symlinks_in_path(&d.to_string_lossy())),
        temp_prefix: format!("{TEMP_PREFIX}-{name}-{}", std::process::id()),
    }
}

fn sweep_dead_sandboxes(tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(tmp) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix("updater-e2e-") else { continue };
        let Some(pid) = rest.rsplit('-').next().and_then(|p| p.parse::<i32>().ok()) else { continue };
        // SAFETY: kill with signal 0 only probes whether the process exists.
        let alive = pid == std::process::id() as i32 || unsafe { libc::kill(pid, 0) } == 0;
        if !alive {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn app_name() -> String {
    format!("{APP}.app")
}

fn make_app(dir: &Path, version: &str) -> PathBuf {
    let app = dir.join(app_name());
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(
        app.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{version}</string><key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string></dict></plist>"
        ),
    )
    .unwrap();
    std::fs::write(app.join(format!("Contents/MacOS/{APP}")), format!("#!/bin/sh\necho {version}\n")).unwrap();
    app
}

fn version_of(app: &Path) -> String {
    // empty while the helper has the bundle moved aside (polled mid-swap)
    let Ok(s) = std::fs::read_to_string(app.join("Contents/Info.plist")) else { return String::new() };
    s.split("<string>").nth(1).and_then(|t| t.split('<').next()).unwrap_or_default().to_string()
}

/// `ditto -c -k --sequesterRsrc --keepParent <App>.app <App>-<v>.zip` like the release packaging.
fn make_zip(dir: &Path, version: &str) -> PathBuf {
    let src = dir.join(format!("src-{version}"));
    let app = make_app(&src, version);
    let zip = dir.join(format!("{APP}-{version}.zip"));
    let st = Command::new("/usr/bin/ditto").args(["-c", "-k", "--sequesterRsrc", "--keepParent"]).arg(&app).arg(&zip).status().unwrap();
    assert!(st.success());
    zip
}

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    f()
}

/// A stand-in for the running app process (the helper waits for it to exit).
fn fake_app_process() -> Child {
    Command::new("/bin/sleep").arg("600").spawn().unwrap()
}

/// Fake `/usr/bin/open` that records its argument instead of launching anything.
fn fake_opener(dir: &Path) -> (PathBuf, PathBuf) {
    let marker = dir.join("opened.txt");
    let bin = dir.join("fake-open.sh");
    std::fs::write(&bin, format!("#!/bin/sh\necho \"$1\" >> \"{}\"\n", marker.display())).unwrap();
    Command::new("/bin/chmod").arg("+x").arg(&bin).status().unwrap();
    (bin, marker)
}

// ---------- host ----------

#[derive(Default)]
struct Defaults {
    bools: HashMap<String, bool>,
    strings: HashMap<String, String>,
    dates: HashMap<String, SystemTime>,
}

struct TestHost {
    bundle: String,
    version: String,
    defaults: Mutex<Defaults>,
    notifications: Mutex<Vec<(String, String)>>,
    terminated: Mutex<bool>,
    fake_pid: u32,
    opener: String,
    armed: Mutex<Vec<(String, String, bool)>>,
}

impl TestHost {
    fn new(bundle: &Path, version: &str, fake_pid: u32, opener: &Path) -> Arc<Self> {
        Arc::new(Self {
            bundle: bundle.to_string_lossy().into_owned(),
            version: version.into(),
            defaults: Mutex::default(),
            notifications: Mutex::default(),
            terminated: Mutex::new(false),
            fake_pid,
            opener: opener.to_string_lossy().into_owned(),
            armed: Mutex::default(),
        })
    }
}

impl UpdaterHost for TestHost {
    fn bool(&self, key: &str) -> Option<bool> {
        self.defaults.lock().unwrap().bools.get(key).copied()
    }
    fn set_bool(&self, key: &str, v: bool) {
        self.defaults.lock().unwrap().bools.insert(key.into(), v);
    }
    fn string(&self, key: &str) -> Option<String> {
        self.defaults.lock().unwrap().strings.get(key).cloned()
    }
    fn set_string(&self, key: &str, v: &str) {
        self.defaults.lock().unwrap().strings.insert(key.into(), v.into());
    }
    fn date(&self, key: &str) -> Option<SystemTime> {
        self.defaults.lock().unwrap().dates.get(key).copied()
    }
    fn set_date(&self, key: &str, v: SystemTime) {
        self.defaults.lock().unwrap().dates.insert(key.into(), v);
    }
    fn remove(&self, key: &str) {
        let mut d = self.defaults.lock().unwrap();
        d.bools.remove(key);
        d.strings.remove(key);
        d.dates.remove(key);
    }
    fn resolved_bundle_path(&self) -> String {
        kit_updater::resolving_symlinks_in_path(&self.bundle)
    }
    fn current_version(&self) -> String {
        self.version.clone()
    }
    fn notify(&self, title: &str, body: &str) {
        self.notifications.lock().unwrap().push((title.into(), body.into()));
    }
    fn localized(&self, key: &str) -> String {
        if key == "update.notify" { "Version {v} is available".into() } else { key.into() }
    }
    fn terminate(&self) {
        *self.terminated.lock().unwrap() = true;
    }
    fn apply_on_quit(&self, staged_app: &str, dest: &str, relaunch: bool) {
        self.armed.lock().unwrap().push((staged_app.into(), dest.into(), relaunch));
        spawn_swap_helper(&swap_script(staged_app, dest, self.fake_pid, relaunch, &self.opener), &[]);
    }
}

fn feed_json(base: &str, version: &str, zip_size: u64, body: &str, with_sidecar: bool) -> Vec<u8> {
    let mut assets = vec![
        format!(r#"{{"name":"{APP}_{version}_aarch64.dmg","browser_download_url":"{base}/dl/x.dmg","size":1}}"#),
        format!(r#"{{"name":"{APP}-{version}.zip","browser_download_url":"{base}/dl/{APP}-{version}.zip","size":{zip_size}}}"#),
    ];
    if with_sidecar {
        assets.push(format!(
            r#"{{"name":"{APP}-{version}.zip.sha256","browser_download_url":"{base}/dl/{APP}-{version}.zip.sha256","size":65}}"#
        ));
    }
    let body = serde_json::to_string(body).unwrap();
    format!(
        r#"[{{"tag_name":"v9.9.9-rc","body":"SHA256: {h}","prerelease":true,"published_at":null,"assets":[{{"name":"a.zip","browser_download_url":"{base}/nope","size":1}}]}},
           {{"tag_name":"v{version}","body":{body},"prerelease":false,"published_at":"2026-12-01T10:00:00Z","assets":[{a}]}},
           {{"tag_name":"v1.7.1","body":"SHA256: {h}","prerelease":false,"published_at":null,"assets":[{{"name":"{APP}-1.7.1.zip","browser_download_url":"{base}/old","size":1}}]}}]"#,
        h = "f".repeat(64),
        a = assets.join(",")
    )
    .into_bytes()
}

struct Rig {
    dir: Sandbox,
    routes: Routes,
    base: String,
    bundle: PathBuf,
    staging: PathBuf,
    opened: PathBuf,
    fake: Child,
    host: Arc<TestHost>,
    events: Arc<Mutex<Vec<UpdaterEvent>>>,
}

fn rig(name: &str, version_new: &str, sha_override: Option<&str>) -> Rig {
    let dir = sandbox(name);
    let (base, routes) = serve();
    let bundle = make_app(&dir.join("Applications"), "1.7.1");
    let zip = make_zip(&dir, version_new);
    let sha = sha_override.map(str::to_string).unwrap_or_else(|| sha256_hex_of_file(&zip).unwrap());
    let zip_bytes = std::fs::read(&zip).unwrap();
    {
        let mut r = routes.lock().unwrap();
        r.insert(
            FEED_PATH.into(),
            (200, feed_json(&base, version_new, zip_bytes.len() as u64, "## 🇬🇧 English\n- new\n---\nSHA256: none", true)),
        );
        r.insert(format!("/dl/{APP}-{version_new}.zip"), (200, zip_bytes));
        r.insert(format!("/dl/{APP}-{version_new}.zip.sha256"), (200, format!("{sha}\n").into_bytes()));
    }
    let (opener, opened) = fake_opener(&dir);
    let fake = fake_app_process();
    let host = TestHost::new(&bundle, "1.7.1", fake.id(), &opener);
    Rig { staging: dir.join("AS/PendingUpdate"), dir, routes, base, bundle, opened, fake, host, events: Arc::default() }
}

impl Drop for Rig {
    /// The stand-in app process never outlives its test.
    fn drop(&mut self) {
        let _ = self.fake.kill();
        let _ = self.fake.wait();
    }
}

impl Rig {
    fn config(&self) -> UpdaterConfig {
        config(&self.base, &self.dir, &self.staging)
    }

    fn service_with(&self, config: UpdaterConfig, cold: Duration) -> UpdaterService {
        let ev = self.events.clone();
        UpdaterService::new(
            self.host.clone(),
            config,
            UpdaterTimings { background_interval: Duration::from_secs(1800), cold_launch_delay: cold, ..Default::default() },
            Arc::new(move |e| ev.lock().unwrap().push(e)),
        )
    }

    fn service(&self, cold: Duration) -> UpdaterService {
        self.service_with(self.config(), cold)
    }
}

#[test]
fn auto_update_check_download_verify_stage_quit_swap_relaunch() {
    let mut rig = rig("auto", "1.8.0", None);
    let k = keys();
    rig.host.set_bool(&k.onboarded, true);
    rig.host.set_string(&k.last_announced, "1.7.1");
    // stale leftovers from an older interrupted swap → selfHeal removes them
    let stale_new = rig.dir.join(format!("Applications/{}.new", app_name()));
    std::fs::create_dir_all(&stale_new).unwrap();
    let svc = rig.service(Duration::from_millis(100));
    assert!(!stale_new.exists(), "selfHeal drops .new");

    assert!(wait_until(Duration::from_secs(20), || matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_))), "{:?}", svc.phase());
    let events = rig.events.lock().unwrap().clone();
    assert!(events.contains(&UpdaterEvent::Phase(UpdaterPhase::Downloading(0.0))));
    assert!(events.iter().any(|e| matches!(e, UpdaterEvent::Phase(UpdaterPhase::Downloading(p)) if *p == 1.0)));
    assert!(events.contains(&UpdaterEvent::Phase(UpdaterPhase::Installing)));
    assert!(!events.contains(&UpdaterEvent::Phase(UpdaterPhase::Checking)), "silent check");
    let UpdaterPhase::ReadyToInstall(r) = svc.phase() else { unreachable!() };
    assert_eq!(r.version, "1.8.0");
    assert_eq!(svc.pending_release().map(|p| p.version).as_deref(), Some("1.8.0"));
    let p = svc.download_progress().expect("download progress");
    assert!(p.total > 0 && p.received == p.total, "{p:?}");
    let staged = rig.staging.join(app_name());
    assert_eq!(rig.host.string(&k.pending_version).as_deref(), Some("1.8.0"));
    assert_eq!(rig.host.string(&k.pending_path).as_deref(), Some(staged.to_str().unwrap()));
    assert_eq!(version_of(&staged), "1.8.0");
    assert!(rig.host.date(&k.last_check).is_some());
    assert!(rig.host.notifications.lock().unwrap().is_empty(), "auto mode never notifies");

    svc.restart();
    assert!(*rig.host.terminated.lock().unwrap());
    assert!(rig.host.string(&k.pending_path).is_none() && rig.host.string(&k.pending_version).is_none());
    // helper waits for the "app" to exit
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(version_of(&rig.bundle), "1.7.1", "no swap while the app runs");
    rig.fake.kill().unwrap();
    rig.fake.wait().unwrap();
    assert!(wait_until(Duration::from_secs(15), || rig.opened.exists()), "relaunch observed");
    assert_eq!(std::fs::read_to_string(&rig.opened).unwrap().trim(), rig.bundle.to_str().unwrap());
    assert_eq!(version_of(&rig.bundle), "1.8.0");
    assert!(!rig.dir.join(format!("Applications/{}.bak", app_name())).exists());
    assert!(!stale_new.exists());
    assert!(wait_until(Duration::from_secs(5), || !rig.staging.exists()), "PendingUpdate removed");

    // Next launch = new version: pending cleared at init, no re-offer.
    drop(svc);
    let host2 = TestHost::new(&rig.bundle, "1.8.0", 0, Path::new("/usr/bin/false"));
    host2.set_string(&k.pending_version, "1.8.0");
    host2.set_string(&k.pending_path, "/nonexistent");
    let svc2 = UpdaterService::new(host2.clone(), rig.config(), UpdaterTimings::default(), Arc::new(|_| {}));
    assert!(host2.string(&k.pending_version).is_none() && host2.string(&k.pending_path).is_none());
    svc2.check_now();
    assert!(wait_until(Duration::from_secs(10), || matches!(svc2.phase(), UpdaterPhase::UpToDate(_))), "{:?}", svc2.phase());
}

#[test]
fn manual_mode_available_notifies_once_then_download_and_quit_without_relaunch() {
    let mut rig = rig("manual", "2.0.0", None);
    let k = keys();
    rig.host.set_bool(&k.auto_update, false);
    let svc = rig.service(Duration::from_millis(50));
    assert!(!svc.auto_update());
    assert!(wait_until(Duration::from_secs(10), || matches!(svc.phase(), UpdaterPhase::Available(_))), "{:?}", svc.phase());
    // fresh install (not onboarded) → lastAnnounced set, nothing announced
    assert!(wait_until(Duration::from_secs(5), || rig.host.string(&k.last_announced).as_deref() == Some("1.7.1")));
    assert!(svc.whats_new().is_none());
    // a second silent check is throttled; a forced one does not re-notify
    svc.check_in_background();
    svc.check_now();
    assert!(wait_until(Duration::from_secs(10), || matches!(svc.phase(), UpdaterPhase::Available(_))));
    assert_eq!(rig.host.notifications.lock().unwrap().as_slice(), [(APP.to_string(), "Version 2.0.0 is available".to_string())]);
    assert_eq!(rig.host.string(&k.notified).as_deref(), Some("2.0.0"));

    svc.update();
    assert!(wait_until(Duration::from_secs(20), || matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_))), "{:?}", svc.phase());
    // re-check reuses the staged app
    svc.check_now();
    assert!(wait_until(Duration::from_secs(10), || matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_))));

    UpdaterService::apply_pending_on_quit(&*rig.host, &rig.config());
    assert!(!rig.host.armed.lock().unwrap().last().unwrap().2, "relaunch == false");
    assert!(rig.host.string(&k.pending_path).is_none());
    rig.fake.kill().unwrap();
    rig.fake.wait().unwrap();
    assert!(wait_until(Duration::from_secs(15), || version_of(&rig.bundle) == "2.0.0"));
    assert!(wait_until(Duration::from_secs(5), || !rig.staging.exists()));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!rig.opened.exists(), "quit-time apply never relaunches");
}

/// An app with its own 1.x key spellings (one name per field, no common layout) and no system
/// notification: every read/write goes to exactly those names, nothing else is written.
#[test]
fn explicit_legacy_keys_and_notifications_off() {
    let mut rig = rig("legacy-keys", "2.0.0", None);
    let legacy = UpdaterKeys {
        auto_update: "legacy.update.auto".into(),
        last_check: "legacy.update.lastcheck".into(),
        pending_version: "legacy.update.pending.version".into(),
        pending_path: "legacy.update.pending.path".into(),
        last_announced: "legacy.whatsnew.version".into(),
        notified: "legacy.update.notified".into(),
        onboarded: "legacy.onboarded".into(),
    };
    rig.host.set_bool(&legacy.auto_update, false);
    rig.host.set_bool(&legacy.onboarded, true);
    rig.host.set_string(&legacy.last_announced, "1.7.1");
    let cfg = UpdaterConfig { keys: legacy.clone(), notify_available: false, ..rig.config() };
    let svc = rig.service_with(cfg.clone(), Duration::from_millis(50));
    assert!(!svc.auto_update(), "reads the legacy auto key");
    assert!(wait_until(Duration::from_secs(10), || matches!(svc.phase(), UpdaterPhase::Available(_))), "{:?}", svc.phase());
    assert!(rig.host.date(&legacy.last_check).is_some());
    std::thread::sleep(Duration::from_millis(200));
    assert!(rig.host.notifications.lock().unwrap().is_empty(), "notify_available = false");
    assert!(rig.host.string(&legacy.notified).is_none());

    svc.update();
    assert!(wait_until(Duration::from_secs(20), || matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_))), "{:?}", svc.phase());
    assert_eq!(rig.host.string(&legacy.pending_version).as_deref(), Some("2.0.0"));
    assert!(rig.host.string(&legacy.pending_path).is_some());
    let d = rig.host.defaults.lock().unwrap();
    let all: Vec<&String> = d.bools.keys().chain(d.strings.keys()).chain(d.dates.keys()).collect();
    assert!(all.iter().all(|k| k.starts_with("legacy.")), "only configured keys touched: {all:?}");
    drop(d);
    UpdaterService::apply_pending_on_quit(&*rig.host, &cfg);
    assert!(rig.host.string(&legacy.pending_path).is_none() && rig.host.string(&legacy.pending_version).is_none());
    rig.fake.kill().unwrap();
    rig.fake.wait().unwrap();
    assert!(wait_until(Duration::from_secs(15), || version_of(&rig.bundle) == "2.0.0"));
    assert!(wait_until(Duration::from_secs(5), || !rig.staging.exists()), "helper finished");
}

#[test]
fn checksum_mismatch_and_missing_checksum_fail() {
    let mut rig = rig("badsha", "1.9.0", Some(&"0".repeat(64)));
    let svc = rig.service(Duration::from_millis(50));
    assert!(wait_until(Duration::from_secs(10), || matches!(svc.phase(), UpdaterPhase::Failed(_))), "{:?}", svc.phase());
    assert_eq!(svc.phase(), UpdaterPhase::Failed("update.err.checksum".into()));
    assert!(rig.host.string(&keys().pending_path).is_none());
    assert_eq!(version_of(&rig.bundle), "1.7.1");

    // sidecar wins over notes: sidecar without a hash + notes hash → notes used; neither → missing
    let release = kit_updater::UpdateRelease {
        version: "1.9.0".into(),
        notes: String::new(),
        download_url: format!("{}/dl/{APP}-1.9.0.zip", rig.base),
        sha256: None,
        sha256_asset_url: Some(format!("{}/dl/empty.sha256", rig.base)),
        size_bytes: 1,
        published_at: None,
        is_prerelease: false,
    };
    rig.routes.lock().unwrap().insert("/dl/empty.sha256".into(), (200, b"nothing".to_vec()));
    let engine = UpdateEngine::new(&config(&rig.base, &rig.dir, &rig.dir.join("st")));
    let token = kit_platform::http::CancelToken::new();
    let err = engine.download_and_verify(&release, &|_| {}, &token).unwrap_err();
    assert_eq!(kit_updater::error_key(&err), "update.err.missingChecksum");
    rig.fake.kill().unwrap();
}

/// The engine sends the configured User-Agent (the fake feed answers 400 to anything else) and
/// names the downloaded zip `$TMPDIR/<temp_prefix>-<UUID>.zip`.
#[test]
fn engine_uses_configured_user_agent_and_temp_prefix() {
    let mut rig = rig("engine-cfg", "1.9.2", None);
    let cfg = rig.config();
    let engine = UpdateEngine::new(&cfg);
    assert_eq!(engine.feed_url(), format!("{}{FEED_PATH}", rig.base));
    let release = engine.check_for_update("1.7.1", kit_updater::UpdateChannel::Stable).unwrap().expect("1.9.2 offered");
    assert_eq!(release.version, "1.9.2");
    let token = kit_platform::http::CancelToken::new();
    let zip = engine.download_and_verify(&release, &|_| {}, &token).unwrap();
    let name = zip.file_name().unwrap().to_string_lossy().into_owned();
    assert!(name.starts_with(&format!("{}-", rig.dir.temp_prefix)) && name.ends_with(".zip"), "{name}");
    assert_eq!(zip.parent().unwrap(), std::env::temp_dir().as_path());
    // the verified zip is the caller's until it sweeps it (the service deletes it after staging)
    assert!(zip.is_file());
    assert_eq!(engine.remove_stale_downloads(), 1);
    assert!(!zip.exists());

    // another User-Agent → the feed refuses (400) → BadResponse
    let other = UpdateEngine::new(&UpdaterConfig { user_agent: "Someone-Else".into(), ..cfg });
    assert!(matches!(other.check_for_update("1.7.1", kit_updater::UpdateChannel::Stable), Err(kit_updater::UpdateError::BadResponse)));
    rig.fake.kill().unwrap();
}

/// `<temp_prefix>-*` entries of `tmp` (the engine's downloads and anything else it might create).
fn downloads(tmp: &Path, temp_prefix: &str) -> Vec<String> {
    let prefix = format!("{temp_prefix}-");
    let Ok(entries) = std::fs::read_dir(tmp) else { return Vec::new() };
    entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(&prefix)).collect()
}

/// PLAN §11: once staged, the downloaded zip is gone (1.x left it in `$TMPDIR`); PendingUpdate stays.
#[test]
fn success_leaves_no_zip() {
    let mut rig = rig("zip-ok", "1.9.4", None);
    let svc = rig.service(Duration::from_millis(50));
    assert!(wait_until(Duration::from_secs(20), || matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_))), "{:?}", svc.phase());
    assert_eq!(version_of(&rig.staging.join(app_name())), "1.9.4", "PendingUpdate keeps the staged app");
    assert!(rig.host.string(&keys().pending_path).is_some());
    assert_eq!(downloads(&std::env::temp_dir(), &rig.dir.temp_prefix), Vec::<String>::new());
    rig.fake.kill().unwrap();
}

/// PLAN §11: a failed checksum deletes the zip at once — through the service and the bare engine.
#[test]
fn checksum_failure_leaves_no_zip() {
    let mut rig = rig("zip-badsha", "1.9.5", Some(&"0".repeat(64)));
    let svc = rig.service(Duration::from_millis(50));
    assert!(wait_until(Duration::from_secs(10), || matches!(svc.phase(), UpdaterPhase::Failed(_))), "{:?}", svc.phase());
    assert_eq!(svc.phase(), UpdaterPhase::Failed("update.err.checksum".into()));
    assert_eq!(downloads(&std::env::temp_dir(), &rig.dir.temp_prefix), Vec::<String>::new());
    assert!(!rig.staging.exists(), "nothing staged");

    let engine = UpdateEngine::new(&rig.config());
    let release = engine.check_for_update("1.7.1", kit_updater::UpdateChannel::Stable).unwrap().expect("1.9.5 offered");
    let token = kit_platform::http::CancelToken::new();
    let err = engine.download_and_verify(&release, &|_| {}, &token).unwrap_err();
    assert!(matches!(err, kit_updater::UpdateError::ChecksumMismatch), "{err:?}");
    assert_eq!(downloads(&std::env::temp_dir(), &rig.dir.temp_prefix), Vec::<String>::new());
    rig.fake.kill().unwrap();
}

const CRASH_MODE: &str = "KIT_UPDATER_E2E_CRASH_MODE";

/// A download SIGKILLed mid-body (no destructor or handler runs) leaves exactly one file in its
/// private `$TMPDIR` — `<temp_prefix>-<UUID>.zip` — and the next check (a fresh process, like the
/// next launch) deletes it.
#[test]
fn crash_mid_download_leaves_one_zip_next_check_cleans() {
    let rig = rig("zip-crash", "1.9.6", None);
    rig.routes.lock().unwrap().insert(format!("/dl/{APP}-1.9.6.zip"), (STALL, vec![b'z'; 64 * 1024]));
    let tmp = rig.dir.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let child = |mode: &str| {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "crash_child", "--ignored", "--test-threads=1", "--quiet"])
            .env("TMPDIR", &tmp)
            .env(CRASH_MODE, mode)
            .env("KIT_UPDATER_E2E_BASE", &rig.base)
            .env("KIT_UPDATER_E2E_PREFIX", &rig.dir.temp_prefix)
            .env("KIT_UPDATER_E2E_DIR", &*rig.dir);
        c
    };
    let mut dl = child("download").spawn().unwrap();
    let partial = |n: &String| std::fs::metadata(tmp.join(n)).is_ok_and(|m| m.len() > 0);
    let started = wait_until(Duration::from_secs(20), || downloads(&tmp, &rig.dir.temp_prefix).iter().any(partial));
    let _ = dl.kill(); // SIGKILL
    let _ = dl.wait();
    assert!(started, "the download never wrote: {:?}", std::fs::read_dir(&tmp).map(|d| d.count()));
    let left: Vec<String> = std::fs::read_dir(&tmp).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left.len(), 1, "at most one temp file: {left:?}");
    let uuid = left[0].strip_prefix(&format!("{}-", rig.dir.temp_prefix)).and_then(|r| r.strip_suffix(".zip"));
    assert!(uuid.is_some_and(|u| u.len() == 36), "{left:?}");

    let out = child("check").output().unwrap();
    assert!(out.status.success(), "check child: {}", String::from_utf8_lossy(&out.stdout));
    let left: Vec<String> = std::fs::read_dir(&tmp).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, Vec::<String>::new(), "the next check sweeps it");
}

/// Child process of [`crash_mid_download_leaves_one_zip_next_check_cleans`]; a no-op without its env.
#[test]
#[ignore = "child process of crash_mid_download_leaves_one_zip_next_check_cleans"]
fn crash_child() {
    let Ok(mode) = std::env::var(CRASH_MODE) else { return };
    let var = |k: &str| std::env::var(k).unwrap();
    let dir = PathBuf::from(var("KIT_UPDATER_E2E_DIR"));
    let cfg = config_with_prefix(&var("KIT_UPDATER_E2E_BASE"), &var("KIT_UPDATER_E2E_PREFIX"), &dir.join("AS/PendingUpdate"));
    match mode.as_str() {
        "download" => {
            let engine = UpdateEngine::new(&cfg);
            let release = engine.check_for_update("1.7.1", kit_updater::UpdateChannel::Stable).unwrap().expect("1.9.6 offered");
            let token = kit_platform::http::CancelToken::new();
            let r = engine.download_and_verify(&release, &|_| {}, &token);
            panic!("the stalled download returned before the kill: {r:?}");
        }
        "check" => {
            let host = TestHost::new(&dir.join(format!("Applications/{}", app_name())), "1.7.1", 0, Path::new("/usr/bin/false"));
            let timings = UpdaterTimings { cold_launch_delay: Duration::from_secs(3600), ..Default::default() };
            let svc = UpdaterService::new(host, cfg, timings, Arc::new(|_| {}));
            svc.check_now();
            assert!(wait_until(Duration::from_secs(10), || matches!(svc.phase(), UpdaterPhase::Available(_))), "{:?}", svc.phase());
        }
        other => panic!("unknown mode {other}"),
    }
}

#[test]
fn sage_1x_cadence_launch_check_is_throttled() {
    let t = UpdaterTimings::sage_1x();
    assert_eq!((t.background_interval, t.poll_interval), (Duration::from_secs(6 * 3600), Duration::from_secs(24 * 3600)));
    assert!(!t.cold_launch_forced);
    let k = keys();

    // Checked 1 h ago: the throttled launch check does nothing (Sage 1.x `checkInBackground`).
    let rig_recent = rig("sage-cadence-recent", "1.8.0", None);
    let recent = SystemTime::now() - Duration::from_secs(3600);
    rig_recent.host.set_date(&k.last_check, recent);
    let svc = UpdaterService::new(rig_recent.host.clone(), rig_recent.config(), t, Arc::new(|_| {}));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(svc.phase(), UpdaterPhase::UpToDate(recent), "no launch check inside the 6 h throttle");
    assert_eq!(rig_recent.host.date(&k.last_check), Some(recent));

    // Checked 7 h ago: the launch check runs and auto-downloads (auto-update default on).
    let rig_stale = rig("sage-cadence-stale", "1.8.0", None);
    rig_stale.host.set_date(&k.last_check, SystemTime::now() - Duration::from_secs(7 * 3600));
    let svc = UpdaterService::new(rig_stale.host.clone(), rig_stale.config(), t, Arc::new(|_| {}));
    assert!(
        wait_until(Duration::from_secs(20), || matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_))),
        "{:?}",
        svc.phase()
    );
}

#[test]
fn manual_check_offline_fails_network_silent_keeps_phase() {
    let dir = sandbox("offline");
    let bundle = make_app(&dir, "1.7.1");
    let host = TestHost::new(&bundle, "1.7.1", 0, Path::new("/usr/bin/false"));
    let last = SystemTime::now() - Duration::from_secs(60);
    host.set_date(&keys().last_check, last);
    let cfg = UpdaterConfig { feed_url: Some("http://127.0.0.1:9/releases?per_page=20".into()), ..config("unused", &dir, &dir.join("st")) };
    let svc = UpdaterService::new(host, cfg, UpdaterTimings { cold_launch_delay: Duration::from_millis(10), ..Default::default() }, Arc::new(|_| {}));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(svc.phase(), UpdaterPhase::UpToDate(last), "silent failure leaves the phase");
    svc.check_now();
    assert!(wait_until(Duration::from_secs(10), || svc.phase() == UpdaterPhase::Failed("update.err.network".into())), "{:?}", svc.phase());
}

#[test]
fn whats_new_after_update_and_dismiss() {
    let dir = sandbox("whatsnew");
    let (base, routes) = serve();
    let notes = "{\"body\":\"## Notes\\n- x\"}".as_bytes().to_vec();
    routes.lock().unwrap().insert(format!("/repos/{REPO}/releases/tags/v1.8.0"), (200, notes));
    routes.lock().unwrap().insert(FEED_PATH.into(), (200, b"[]".to_vec()));
    let bundle = make_app(&dir, "1.8.0");
    let k = keys();
    let host = TestHost::new(&bundle, "1.8.0", 0, Path::new("/usr/bin/false"));
    host.set_bool(&k.onboarded, true);
    host.set_string(&k.last_announced, "1.7.1");
    let cfg = config(&base, &dir, &dir.join("st"));
    let svc = UpdaterService::new(host.clone(), cfg.clone(), UpdaterTimings::default(), Arc::new(|_| {}));
    assert!(wait_until(Duration::from_secs(10), || svc.whats_new().is_some()));
    assert_eq!(svc.whats_new().unwrap().body, "## Notes\n- x");
    svc.dismiss_whats_new();
    assert!(svc.whats_new().is_none());
    assert_eq!(host.string(&k.last_announced).as_deref(), Some("1.8.0"));

    // 404 → marked announced, nothing shown
    host.set_string(&k.last_announced, "1.7.1");
    let host404 = TestHost::new(&bundle, "1.8.1", 0, Path::new("/usr/bin/false"));
    host404.set_bool(&k.onboarded, true);
    let svc404 = UpdaterService::new(host404.clone(), cfg, UpdaterTimings::default(), Arc::new(|_| {}));
    assert!(wait_until(Duration::from_secs(10), || host404.string(&k.last_announced).as_deref() == Some("1.8.1")));
    assert!(svc404.whats_new().is_none());
}

/// The 2.0 showcase: built in (no release body needed), shown once to 1.x users, never on a
/// fresh install, re-shown only if the app quit before it was dismissed.
#[test]
fn showcase_once_after_1x_to_2_0_never_on_fresh_install() {
    let dir = sandbox("showcase");
    let (base, routes) = serve();
    // no release body for v2.0.0 (404): the showcase must not depend on it
    routes.lock().unwrap().insert(FEED_PATH.into(), (200, b"[]".to_vec()));
    let bundle = make_app(&dir, "2.0.0");
    let cfg = config(&base, &dir, &dir.join("st"));
    let k = keys();
    let launch = |host: &Arc<TestHost>| UpdaterService::new(host.clone(), cfg.clone(), UpdaterTimings::default(), Arc::new(|_| {}));
    let settle = || std::thread::sleep(Duration::from_millis(400));

    // 1.7.1 → 2.0.0
    let updated = TestHost::new(&bundle, "2.0.0", 0, Path::new("/usr/bin/false"));
    updated.set_bool(&k.onboarded, true);
    updated.set_string(&k.last_announced, "1.7.1");
    let svc = launch(&updated);
    assert!(wait_until(Duration::from_secs(10), || svc.whats_new().is_some()));
    assert_eq!(svc.whats_new().unwrap(), WhatsNew { version: "2.0.0".into(), body: String::new(), showcase: true });
    // quit without dismissing → shown again on the next launch
    drop(svc);
    let svc = launch(&updated);
    assert!(wait_until(Duration::from_secs(10), || svc.whats_new().is_some_and(|w| w.showcase)));
    svc.dismiss_whats_new();
    assert!(svc.whats_new().is_none());
    assert_eq!(updated.string(&k.last_announced).as_deref(), Some("2.0.0"));
    // second launch after dismissing: nothing
    let svc = launch(&updated);
    settle();
    assert!(svc.whats_new().is_none());
    assert_eq!(updated.string(&k.last_announced).as_deref(), Some("2.0.0"));

    // fresh install of 2.0.0: onboarding instead, the version is recorded as announced
    let fresh = TestHost::new(&bundle, "2.0.0", 0, Path::new("/usr/bin/false"));
    let svc = launch(&fresh);
    assert!(wait_until(Duration::from_secs(10), || fresh.string(&k.last_announced).as_deref() == Some("2.0.0")));
    assert!(svc.whats_new().is_none());
    // onboarding finished, next launch: still nothing
    fresh.set_bool(&k.onboarded, true);
    let svc = launch(&fresh);
    settle();
    assert!(svc.whats_new().is_none());
}

// ---------- helper script: rollback + selfHeal ----------
#[test]
fn swap_killed_midway_self_heal_restores_old_bundle() {
    // helper is SIGKILLed right after DST was moved to .bak (no trap can run) → the next
    // launch's selfHeal moves .bak back.
    let dir = sandbox("rollback-kill");
    let bundle = make_app(&dir.join("Applications"), "1.7.1");
    let staged = make_app(&dir.join("PendingUpdate"), "1.8.0");
    let bin = fake_mv_dir(&dir, "kill -KILL $PPID; exit 1");
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let script = swap_script(staged.to_str().unwrap(), bundle.to_str().unwrap(), 999_999, true, "/usr/bin/false");
    spawn_swap_helper(&script, &[("PATH", &path)]);
    let bak = dir.join(format!("Applications/{}.bak", app_name()));
    assert!(wait_until(Duration::from_secs(15), || bak.exists() && !bundle.exists()));
    std::thread::sleep(Duration::from_millis(300));
    engine::self_heal_at(bundle.to_str().unwrap());
    assert_eq!(version_of(&bundle), "1.7.1");
    assert!(!bak.exists() && !dir.join(format!("Applications/{}.new", app_name())).exists());
}

fn fake_mv_dir(dir: &Path, behavior: &str) -> PathBuf {
    let bin = dir.join("fakebin");
    std::fs::create_dir_all(&bin).unwrap();
    // misbehave only for the NEW → DST move; everything else is the real mv
    let script = format!("#!/bin/sh\ncase \"$1\" in *.app.new) {behavior} ;; esac\nexec /bin/mv \"$@\"\n");
    std::fs::write(bin.join("mv"), script).unwrap();
    Command::new("/bin/chmod").arg("+x").arg(bin.join("mv")).status().unwrap();
    bin
}

fn run_helper_with_fake_mv(name: &str, behavior: &str) -> (Sandbox, PathBuf) {
    let dir = sandbox(name);
    let bundle = make_app(&dir.join("Applications"), "1.7.1");
    let staged = make_app(&dir.join("PendingUpdate"), "1.8.0");
    let (opener, opened) = fake_opener(&dir);
    let bin = fake_mv_dir(&dir, behavior);
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let mut fake = fake_app_process();
    let script = swap_script(staged.to_str().unwrap(), bundle.to_str().unwrap(), fake.id(), true, opener.to_str().unwrap());
    spawn_swap_helper(&script, &[("PATH", &path)]);
    fake.kill().unwrap();
    fake.wait().unwrap();
    assert!(wait_until(Duration::from_secs(15), || !dir.join("PendingUpdate").exists()), "helper finished");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!opened.exists(), "no relaunch after a failed swap");
    (dir, bundle)
}

#[test]
fn swap_failure_rolls_back_old_bundle() {
    let (dir, bundle) = run_helper_with_fake_mv("rollback-fail", "exit 1");
    assert_eq!(version_of(&bundle), "1.7.1");
    assert!(!dir.join(format!("Applications/{}.bak", app_name())).exists());
}

#[test]
fn broken_staged_app_keeps_old_bundle() {
    let dir = sandbox("nosrc");
    let bundle = make_app(&dir.join("Applications"), "1.7.1");
    std::fs::create_dir_all(dir.join("PendingUpdate")).unwrap();
    let script = swap_script(dir.join("PendingUpdate/Missing.app").to_str().unwrap(), bundle.to_str().unwrap(), 999_999, false, "/usr/bin/false");
    spawn_swap_helper(&script, &[]);
    assert!(wait_until(Duration::from_secs(10), || !dir.join("PendingUpdate").exists()));
    assert_eq!(version_of(&bundle), "1.7.1");
    assert!(!dir.join(format!("Applications/{}.new", app_name())).exists());
}

#[test]
fn self_heal_restores_bak_and_refuses_translocation() {
    let dir = sandbox("heal");
    let bundle = make_app(&dir, "1.7.1");
    let bak = dir.join(format!("{}.bak", app_name()));
    let new = dir.join(format!("{}.new", app_name()));
    std::fs::rename(&bundle, &bak).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    engine::self_heal_at(bundle.to_str().unwrap());
    assert_eq!(version_of(&bundle), "1.7.1");
    assert!(!bak.exists() && !new.exists());

    assert_eq!(engine::install_destination_for("/private/var/folders/ab/T/App.app", BUNDLE_ID), None);
    assert_eq!(engine::install_destination_for("/var/folders/x/AppTranslocation/Y/d/App.app", BUNDLE_ID), None);
    // the sandbox bundle carries the configured bundle id → accepted
    assert_eq!(engine::install_destination_for(bundle.to_str().unwrap(), BUNDLE_ID).as_deref(), bundle.to_str());
    // same bundle, another app's configured id → refused
    assert_eq!(engine::install_destination_for(bundle.to_str().unwrap(), "com.example.other"), None);
    // `cargo run` binary dir / non-.app → refused
    assert_eq!(engine::install_destination_for(env!("CARGO_TARGET_TMPDIR"), BUNDLE_ID), None);
    // .app of another bundle id (e.g. an installed prod app seen by a dev build) → refused
    let other = dir.join("Other.app/Contents");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join("Info.plist"),
        "<?xml version=\"1.0\"?>\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>com.example.other</string></dict></plist>",
    )
    .unwrap();
    assert_eq!(engine::install_destination_for(dir.join("Other.app").to_str().unwrap(), BUNDLE_ID), None);
    // no Info.plist → refused
    std::fs::create_dir_all(dir.join("Bare.app")).unwrap();
    assert_eq!(engine::install_destination_for(dir.join("Bare.app").to_str().unwrap(), BUNDLE_ID), None);
}

#[test]
fn non_2xx_zip_download_fails_as_checksum_mismatch() {
    let mut rig = rig("http404", "1.9.1", None);
    rig.routes.lock().unwrap().remove(&format!("/dl/{APP}-1.9.1.zip"));
    let svc = rig.service(Duration::from_millis(50));
    assert!(wait_until(Duration::from_secs(10), || matches!(svc.phase(), UpdaterPhase::Failed(_))), "{:?}", svc.phase());
    assert_eq!(svc.phase(), UpdaterPhase::Failed("update.err.checksum".into()));
    assert_eq!(downloads(&std::env::temp_dir(), &rig.dir.temp_prefix), Vec::<String>::new(), "a 404 creates no file");
    rig.fake.kill().unwrap();
}

#[test]
fn stage_rejects_zip_without_app_and_bad_zip() {
    let dir = sandbox("stage");
    let engine = UpdateEngine::new(&config("unused", &dir, &dir.join("PendingUpdate")));
    let junk = dir.join("junk.zip");
    std::fs::write(&junk, b"not a zip").unwrap();
    assert_eq!(kit_updater::error_key(&engine.stage(&junk).unwrap_err()), "update.err.install");
    std::fs::create_dir_all(dir.join("payload")).unwrap();
    std::fs::write(dir.join("payload/readme.txt"), b"x").unwrap();
    let zip = dir.join("noapp.zip");
    Command::new("/usr/bin/ditto").args(["-c", "-k"]).arg(dir.join("payload")).arg(&zip).status().unwrap();
    assert_eq!(kit_updater::error_key(&engine.stage(&zip).unwrap_err()), "update.err.noApp");
    let mut f = std::fs::File::open(&zip).unwrap();
    let mut b = Vec::new();
    f.read_to_end(&mut b).unwrap();
    assert!(!b.is_empty());
}

// ---------- the real release artifact ----------

fn plist_value(app: &Path, key: &str) -> String {
    let out = Command::new("/usr/bin/plutil")
        .args(["-extract", key, "raw", "-o", "-"])
        .arg(app.join("Contents/Info.plist"))
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn archs(bin: &Path) -> String {
    let out = Command::new("/usr/bin/lipo").arg("-archs").arg(bin).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Release gate: the REAL `<App>-<v>.zip` + `.zip.sha256` of an app release, served by a local
/// feed shaped like a 1.x release (asset order zip, sha256, extra binary, dmg, tar.gz; bilingual
/// body with a `SHA256:` footer), updates an older bundle in a sandbox "Applications" dir:
/// download → verify → stage → quit-time swap → relaunch through a fake opener (nothing is
/// launched). Env: `KIT_OTA_ZIP=<dist>/<App>-<v>.zip` (required), `KIT_OTA_BUNDLE_ID` (required,
/// the release's `CFBundleIdentifier`), `KIT_OTA_FROM` (installed version, default `1.0.0`),
/// `KIT_OTA_ARCHS` (every `Contents/MacOS` binary, default `x86_64 arm64`).
#[test]
#[ignore = "release gate: needs KIT_OTA_ZIP=<dist>/<App>-<v>.zip and KIT_OTA_BUNDLE_ID"]
fn real_release_zip_updates_an_older_bundle() {
    let zip = PathBuf::from(std::env::var_os("KIT_OTA_ZIP").expect("KIT_OTA_ZIP=<dist>/<App>-<v>.zip"));
    let bundle_id = std::env::var("KIT_OTA_BUNDLE_ID").expect("KIT_OTA_BUNDLE_ID=<CFBundleIdentifier of the release>");
    let from = std::env::var("KIT_OTA_FROM").unwrap_or_else(|_| "1.0.0".into());
    let want_archs = std::env::var("KIT_OTA_ARCHS").unwrap_or_else(|_| "x86_64 arm64".into());
    let name = zip.file_name().unwrap().to_string_lossy().into_owned();
    let (app, version) = name.strip_suffix(".zip").and_then(|n| n.rsplit_once('-')).expect("<App>-<v>.zip");
    let (app, version) = (app.to_string(), version.to_string());
    let sidecar = std::fs::read(format!("{}.sha256", zip.display())).expect("<zip>.sha256 next to the zip");
    let sha = sha256_hex_of_file(&zip).unwrap();
    assert_eq!(sidecar, format!("{sha}\n").into_bytes(), "sidecar = 64 lowercase hex + \\n, like 1.x");
    assert!(kit_updater::UpdateLogic::is_newer(&version, &from), "v{version} must be newer than {from}");

    let dir = sandbox("realzip");
    let (base, routes) = serve();
    // an older bundle of the same app at the install location
    let bundle = dir.join(format!("Applications/{app}.app"));
    std::fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
    std::fs::write(
        bundle.join("Contents/Info.plist"),
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleShortVersionString</key><string>{from}</string><key>CFBundleIdentifier</key><string>{bundle_id}</string></dict></plist>"
        ),
    )
    .unwrap();
    let zip_bytes = std::fs::read(&zip).unwrap();
    let asset = |n: &str, size: usize| format!(r#"{{"name":"{n}","browser_download_url":"{base}/dl/{n}","size":{size}}}"#);
    let assets = [
        asset(&name, zip_bytes.len()),
        asset(&format!("{name}.sha256"), sidecar.len()),
        asset("helper-macos-arm64", 1_957_440),
        asset(&format!("{app}_{version}_aarch64.dmg"), 1),
        asset("helper-source.tar.gz", 1),
    ];
    let body = serde_json::to_string(&format!(
        "## 🇬🇧 English — {app} {version}\n\n- new\n\n## 🇷🇺 Русский — {app} {version}\n\n- новое\n\n---\nSHA256: {sha}"
    ))
    .unwrap();
    let feed = format!(
        r#"[{{"tag_name":"v{version}","body":{body},"prerelease":false,"published_at":"2026-12-12T10:00:00Z","assets":[{a}]}},
           {{"tag_name":"v{from}","body":"SHA256: {old}","prerelease":false,"published_at":"2026-12-06T17:59:16Z","assets":[{{"name":"{app}-{from}.zip","browser_download_url":"{base}/old","size":1}}]}}]"#,
        a = assets.join(","),
        old = "f".repeat(64),
    );
    {
        let mut r = routes.lock().unwrap();
        r.insert(FEED_PATH.into(), (200, feed.into_bytes()));
        r.insert(format!("/dl/{name}"), (200, zip_bytes));
        r.insert(format!("/dl/{name}.sha256"), (200, sidecar));
    }
    let (opener, opened) = fake_opener(&dir);
    let mut fake = fake_app_process();
    let host = TestHost::new(&bundle, &from, fake.id(), &opener);
    let k = keys();
    host.set_bool(&k.onboarded, true);
    host.set_string(&k.last_announced, &from);
    let staging = dir.join("AS/PendingUpdate");
    let cfg = UpdaterConfig { bundle_id: bundle_id.clone(), app_name: app.clone(), ..config(&base, &dir, &staging) };
    let svc = UpdaterService::new(
        host.clone(),
        cfg.clone(),
        UpdaterTimings { background_interval: Duration::from_secs(1800), cold_launch_delay: Duration::from_millis(50), ..Default::default() },
        Arc::new(|_| {}),
    );

    // auto mode (default): silent download + sha256 verify + stage
    assert!(wait_until(Duration::from_secs(120), || matches!(svc.phase(), UpdaterPhase::ReadyToInstall(_))), "{:?}", svc.phase());
    let staged = staging.join(format!("{app}.app"));
    assert_eq!(host.string(&k.pending_path).as_deref(), Some(staged.to_str().unwrap()), "single top-level {app}.app");
    assert_eq!(host.string(&k.pending_version).as_deref(), Some(version.as_str()));

    // quit-time swap + relaunch (fake opener records the path, launches nothing)
    svc.restart();
    fake.kill().unwrap();
    fake.wait().unwrap();
    assert!(wait_until(Duration::from_secs(120), || opened.exists()), "relaunch observed");
    assert_eq!(std::fs::read_to_string(&opened).unwrap().trim(), bundle.to_str().unwrap());
    assert!(!dir.join(format!("Applications/{app}.app.bak")).exists() && !dir.join(format!("Applications/{app}.app.new")).exists());
    assert!(wait_until(Duration::from_secs(10), || !staging.exists()), "PendingUpdate removed");

    // the swapped bundle is the release bundle, intact
    assert_eq!(plist_value(&bundle, "CFBundleIdentifier"), bundle_id);
    let exe = plist_value(&bundle, "CFBundleExecutable");
    assert!(bundle.join("Contents/MacOS").join(&exe).is_file(), "CFBundleExecutable {exe} present");
    assert_eq!(plist_value(&bundle, "CFBundleShortVersionString"), version, "= tag");
    assert!(plist_value(&bundle, "CFBundleVersion").parse::<u32>().is_ok());
    assert_eq!(plist_value(&bundle, "LSMinimumSystemVersion"), "14.4");
    for e in std::fs::read_dir(bundle.join("Contents/MacOS")).unwrap().flatten() {
        if e.path().is_file() {
            assert_eq!(archs(&e.path()), want_archs, "{}", e.path().display());
        }
    }
    let verify = Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&bundle).output().unwrap();
    assert!(verify.status.success(), "codesign: {}", String::from_utf8_lossy(&verify.stderr));
    let reference = dir.join("reference");
    assert!(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&zip).arg(&reference).status().unwrap().success());
    let diff = Command::new("/usr/bin/diff").arg("-r").arg(reference.join(format!("{app}.app"))).arg(&bundle).output().unwrap();
    assert!(diff.status.success(), "swapped bundle != zip content: {}", String::from_utf8_lossy(&diff.stdout));

    // next launch = the new version: pending keys cleared, no re-offer of the same release
    drop(svc);
    let host2 = TestHost::new(&bundle, &version, 0, Path::new("/usr/bin/false"));
    host2.set_string(&k.pending_version, &version);
    host2.set_string(&k.pending_path, staged.to_str().unwrap());
    let svc2 = UpdaterService::new(host2.clone(), cfg, UpdaterTimings::default(), Arc::new(|_| {}));
    assert!(host2.string(&k.pending_version).is_none() && host2.string(&k.pending_path).is_none());
    svc2.check_now();
    assert!(wait_until(Duration::from_secs(10), || matches!(svc2.phase(), UpdaterPhase::UpToDate(_))), "{:?}", svc2.phase());
    drop(svc2);

    // a real release bundle now sits in the sandbox: unregister it from LaunchServices (the
    // sandbox is removed on drop)
    let _ = Command::new("/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister")
        .arg("-u")
        .arg(&bundle)
        .status();
}

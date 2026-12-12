//! Port of Sage 1.1.0 `CoreKit/Tests/UpdateLogicTests.swift` (5 tests). The updater logic lives in
//! `kit-updater` (single implementation, Sage config by SageUpdater); these tests pin Sage's 1.x
//! expectations against it.

use kit_updater::{UpdateChannel, UpdateLogic, UpdateRelease};

#[test]
fn test_compare_versions() {
    assert_eq!(UpdateLogic::compare_versions("1.0.0", "1.5.0"), -1);
    assert_eq!(UpdateLogic::compare_versions("1.5.0", "1.5.0"), 0);
    assert_eq!(UpdateLogic::compare_versions("v2.0", "1.9.9"), 1);
    assert_eq!(UpdateLogic::compare_versions("1.10.0", "1.9.0"), 1);
    assert_eq!(UpdateLogic::compare_versions("1.5.0-beta.1", "1.5.0"), 0);
    assert!(UpdateLogic::is_newer("1.0.1", "1.0.0"));
    assert!(!UpdateLogic::is_newer("1.0.0", "1.0.0"));
    // The 2.0.0 release is newer than every 1.x build.
    assert!(UpdateLogic::is_newer("2.0.0", "1.1.0"));
}

fn release(v: &str, prerelease: bool) -> UpdateRelease {
    UpdateRelease {
        version: v.into(),
        notes: String::new(),
        download_url: format!("https://x/{v}.zip"),
        sha256: None,
        sha256_asset_url: None,
        size_bytes: 1,
        published_at: None,
        is_prerelease: prerelease,
    }
}

#[test]
fn test_pick_update_stable_channel() {
    let releases = [
        release("1.0.0", false),
        release("1.2.0", false),
        release("1.3.0-rc", true),
    ];
    assert_eq!(
        UpdateLogic::pick_update(&releases, "1.0.0", UpdateChannel::Stable).map(|r| r.version),
        Some("1.2.0".into())
    );
    assert!(UpdateLogic::pick_update(&releases, "1.2.0", UpdateChannel::Stable).is_none());
}

#[test]
fn test_pick_update_beta_channel() {
    let releases = [release("1.2.0", false), release("1.3.0-rc", true)];
    assert_eq!(
        UpdateLogic::pick_update(&releases, "1.2.0", UpdateChannel::Beta).map(|r| r.version),
        Some("1.3.0-rc".into())
    );
}

#[test]
fn test_sha256_from_notes() {
    let hash = "a".repeat(64);
    assert_eq!(
        UpdateLogic::sha256_from_notes(&format!("Release\nSHA256: {hash}\nbye")),
        Some(hash)
    );
    assert_eq!(UpdateLogic::sha256_from_notes("no hash here"), None);
}

#[test]
fn test_decode_github_releases() {
    let b = "b".repeat(64);
    let json = format!(
        r#"[{{"tag_name":"v1.5.0","body":"notes SHA256: {b}","prerelease":false,
          "published_at":"2026-06-22T10:30:00Z",
          "assets":[{{"name":"Sage-1.5.0.zip","browser_download_url":"https://x/Sage-1.5.0.zip","size":50331648}},
                    {{"name":"Sage-1.5.0.zip.sha256","browser_download_url":"https://x/Sage-1.5.0.zip.sha256","size":65}}]}}]"#
    );
    let releases = UpdateLogic::decode_github_releases(json.as_bytes()).unwrap();
    assert_eq!(releases.len(), 1);
    let r = &releases[0];
    assert_eq!(r.version, "1.5.0");
    assert_eq!(r.size_bytes, 50_331_648);
    assert_eq!(r.sha256.as_deref(), Some(b.as_str()));
    assert!(r.sha256_asset_url.is_some());
    assert!(!r.is_prerelease);
    assert!(r.published_at.is_some());
}

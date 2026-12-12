//! Migration M3 (spec 04 §8 test list): had_voice per Whisper id and for the absent key, invalid
//! size = no voice, symlinked `whisper` / `models` never followed, Intel → GigaAM, guard prevents a
//! second run, download started exactly once.

mod common;

use std::fs;
use std::path::Path;

use common::*;
use kit_platform::hw::with_apple_silicon;
use sage_core::keys;
use sage_speech::Selection;
use sage_speech::migration::{WHISPER_MODELS, had_voice, pin_auto_language_for_former_chinese, run_m3_with};

const MIB: u64 = 1024 * 1024;

/// A sparse `ggml-<id>.bin` of `mib` MiB (no real disk use).
fn whisper_file(root: &Path, id: &str, bytes: u64) {
    let dir = root.join("models/whisper");
    fs::create_dir_all(&dir).unwrap();
    fs::File::create(dir.join(format!("ggml-{id}.bin"))).unwrap().set_len(bytes).unwrap();
}

fn run(suite: &Suite, root: &Path) -> (sage_speech::migration::M3Report, Vec<&'static str>) {
    let mut started = Vec::new();
    let r = run_m3_with(&suite.settings(), root, &mut |id| started.push(id));
    (r, started)
}

#[test]
fn had_voice_for_every_whisper_id_and_absent_key() {
    let root = tempfile::tempdir().unwrap();
    for (id, mib) in WHISPER_MODELS {
        whisper_file(root.path(), id, mib * MIB);
        assert!(had_voice(Some(id), root.path()), "{id}");
    }
    // Absent key = "base" (1.1.0 resolution).
    assert!(had_voice(None, root.path()));
    assert!(!had_voice(Some("medium"), root.path()), "not a 1.1.0 catalog id");
    let empty = tempfile::tempdir().unwrap();
    assert!(!had_voice(None, empty.path()));
    assert!(!had_voice(Some("small"), empty.path()));
}

#[test]
fn invalid_size_is_not_voice() {
    let root = tempfile::tempdir().unwrap();
    whisper_file(root.path(), "base", 142 * MIB * 79 / 100); // < 80 %
    assert!(!had_voice(Some("base"), root.path()));
    whisper_file(root.path(), "base", 142 * MIB * 116 / 100); // > 115 %
    assert!(!had_voice(Some("base"), root.path()));
    whisper_file(root.path(), "base", 142 * MIB * 114 / 100);
    assert!(had_voice(Some("base"), root.path()));
}

#[test]
fn voice_user_gets_default_model_download_and_whisper_removed() {
    with_apple_silicon(true, || {
        let suite = Suite::new("m3voice");
        let root = tempfile::tempdir().unwrap();
        suite.defaults.set_string(keys::MODEL_WHISPER, "small");
        whisper_file(root.path(), "small", 466 * MIB);
        whisper_file(root.path(), "tiny", 75 * MIB);
        let (r, started) = run(&suite, root.path());
        assert!(r.ran && r.had_voice);
        assert_eq!(r.selection, Some(Selection::Model(TINY)));
        assert_eq!(suite.settings().speech_model().as_deref(), Some(TINY));
        assert_eq!(started, vec![TINY], "download started exactly once");
        assert!(r.removed_whisper_dir && !root.path().join("models/whisper").exists());
        assert_eq!(r.freed_bytes, (466 + 75) * MIB);
        assert_eq!(r.removed_files, 2);
        assert!(suite.defaults.string(keys::MODEL_WHISPER).is_none(), "sage.model.whisper removed");
        assert!(suite.settings().whisper_removed());
        assert!(root.path().join("models").is_dir(), "only the whisper folder goes");

        // Guard: a second run changes nothing and starts nothing.
        suite.settings().set_speech_model("off");
        let (r2, started2) = run(&suite, root.path());
        assert!(!r2.ran && started2.is_empty());
        assert_eq!(suite.settings().speech_model().as_deref(), Some("off"));
    });
}

#[test]
fn intel_voice_user_gets_gigaam() {
    with_apple_silicon(false, || {
        let suite = Suite::new("m3intel");
        let root = tempfile::tempdir().unwrap();
        whisper_file(root.path(), "base", 142 * MIB); // key absent → base
        let (r, started) = run(&suite, root.path());
        assert_eq!(r.selection, Some(Selection::Model(GIGA)));
        assert_eq!(started, vec![GIGA]);
    });
}

#[test]
fn non_voice_user_gets_off_without_download() {
    let suite = Suite::new("m3off");
    let root = tempfile::tempdir().unwrap();
    // Owner's machine: key absent, models/whisper empty.
    fs::create_dir_all(root.path().join("models/whisper")).unwrap();
    let (r, started) = run(&suite, root.path());
    assert!(r.ran && !r.had_voice);
    assert_eq!(suite.settings().speech_model().as_deref(), Some("off"));
    assert!(started.is_empty());
    assert!(r.removed_whisper_dir, "empty Whisper folder removed");
    assert_eq!(r.freed_bytes, 0);
}

#[test]
fn chose_no_voice_with_leftover_file_is_off() {
    let suite = Suite::new("m3stale");
    let root = tempfile::tempdir().unwrap();
    // 1.1.0 stored another (deleted) id: mic was hidden although base.bin lingers.
    suite.defaults.set_string(keys::MODEL_WHISPER, "large-v3-turbo");
    whisper_file(root.path(), "base", 142 * MIB);
    let (r, started) = run(&suite, root.path());
    assert!(!r.had_voice && started.is_empty());
    assert!(r.removed_whisper_dir);
}

#[test]
fn symlinked_whisper_dir_is_not_followed() {
    let suite = Suite::new("m3link");
    let root = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::File::create(elsewhere.path().join("ggml-base.bin")).unwrap().set_len(142 * MIB).unwrap();
    fs::create_dir_all(root.path().join("models")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), root.path().join("models/whisper")).unwrap();
    let (r, _) = run(&suite, root.path());
    assert!(r.skipped_not_real_dir && !r.removed_whisper_dir);
    assert!(elsewhere.path().join("ggml-base.bin").exists(), "link target untouched");
    assert!(fs::symlink_metadata(root.path().join("models/whisper")).unwrap().file_type().is_symlink());
    assert!(suite.settings().whisper_removed(), "guard set anyway (runs once)");
}

#[test]
fn symlinked_models_dir_is_not_followed() {
    let suite = Suite::new("m3models");
    let root = tempfile::tempdir().unwrap();
    let real_models = tempfile::tempdir().unwrap();
    fs::create_dir_all(real_models.path().join("whisper")).unwrap();
    fs::write(real_models.path().join("whisper/ggml-tiny.bin"), b"x").unwrap();
    std::os::unix::fs::symlink(real_models.path(), root.path().join("models")).unwrap();
    let (r, _) = run(&suite, root.path());
    assert!(r.skipped_not_real_dir && !r.removed_whisper_dir);
    assert!(real_models.path().join("whisper/ggml-tiny.bin").exists());
}

#[test]
fn nested_links_inside_whisper_are_removed_not_followed() {
    let suite = Suite::new("m3nested");
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep.txt"), b"keep").unwrap();
    whisper_file(root.path(), "tiny", 10);
    std::os::unix::fs::symlink(outside.path(), root.path().join("models/whisper/link")).unwrap();
    let (r, _) = run(&suite, root.path());
    assert!(r.removed_whisper_dir);
    assert_eq!((r.removed_files, r.freed_bytes), (1, 10));
    assert!(outside.path().join("keep.txt").exists());
}

#[test]
fn former_chinese_ui_pins_auto_language() {
    let suite = Suite::new("zh");
    pin_auto_language_for_former_chinese(&suite.settings());
    assert_eq!(suite.settings().speech_language(), "auto");
    suite.settings().set_speech_language("uk");
    pin_auto_language_for_former_chinese(&suite.settings());
    assert_eq!(suite.settings().speech_language(), "uk", "an explicit choice is kept");
}

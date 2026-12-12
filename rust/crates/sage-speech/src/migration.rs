//! Migration M3 (specs/04 §8, ARCHITECTURE.md §8.3): Whisper → TinyASR/GigaAM, once. Called by
//! `sage_app::migrations::run_all()` (SageUpdater) before any UI reads speech state.
//!
//! 1. 1.x voice state (read-only): `old = sage.model.whisper ?? "base"`; `had_voice` = `old` is a
//!    Whisper catalog id and `<AS>/models/whisper/ggml-<old>.bin` passes 1.1.0's `isValid`
//!    (size within [80 %, 115 %] of the catalog MiB size) — i.e. the mic was visible in 1.1.0.
//! 2. `had_voice` → `sage.speech.model = default_id()` (TinyASR; GigaAM on Intel) and its download
//!    starts right away; otherwise `off` (no surprise download).
//! 3. `<AS>/models/whisper` is removed only when it is a real directory and `<AS>/models` is not a
//!    symlink (links are never followed); freed bytes are logged.
//! 4. `sage.model.whisper` removed, `sage.speech.whisperRemoved = true` (guard).

use std::fs;
use std::path::Path;

use sage_core::keys::values;
use sage_core::settings::SettingsOn;

use crate::catalog::{self, Selection, SpeechLanguage};
use crate::config::whisper_dir;
use crate::service::SpeechService;

/// 1.1.0 Whisper catalog: id → size in MiB (`ModelSpecs.swift:139-152`, `mb()` = ×1024²).
pub const WHISPER_MODELS: [(&str, u64); 4] = [("base", 142), ("small", 466), ("tiny", 75), ("large-v3-turbo", 1549)];
/// `SettingsStore.swift:14`: absent key reads as `base`.
pub const WHISPER_DEFAULT: &str = "base";

/// What M3 did (for the log and What's New «freed N MB»).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct M3Report {
    /// False when the guard was already set (nothing touched).
    pub ran: bool,
    pub had_voice: bool,
    /// The new `sage.speech.model`.
    pub selection: Option<Selection>,
    /// Model whose download was started.
    pub download_started: Option<&'static str>,
    /// The Whisper folder was deleted.
    pub removed_whisper_dir: bool,
    /// Left in place because `models` or `models/whisper` is a symlink (or not a directory).
    pub skipped_not_real_dir: bool,
    pub freed_bytes: u64,
    pub removed_files: usize,
}

/// 1.1.0 `ModelStorage.isValid(url, expected)`: the file exists and its size is in
/// [0.8 × expected, 1.15 × expected].
fn whisper_file_valid(path: &Path, expected_mib: u64) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    let expected = (expected_mib * 1024 * 1024) as f64;
    let size = meta.len() as f64;
    size >= expected * 0.8 && size <= expected * 1.15
}

/// The mic button was visible in 1.1.0 for this stored `sage.model.whisper`.
pub fn had_voice(stored: Option<&str>, app_support: &Path) -> bool {
    let id = stored.unwrap_or(WHISPER_DEFAULT);
    WHISPER_MODELS
        .iter()
        .find(|(w, _)| *w == id)
        .is_some_and(|(w, mib)| whisper_file_valid(&whisper_dir(app_support).join(format!("ggml-{w}.bin")), *mib))
}

/// Sum of regular-file sizes under `dir`, never following links.
fn tree_size(dir: &Path) -> (u64, usize) {
    let (mut bytes, mut files) = (0u64, 0usize);
    let Ok(entries) = fs::read_dir(dir) else { return (0, 0) };
    for e in entries.flatten() {
        let Ok(meta) = fs::symlink_metadata(e.path()) else { continue };
        if meta.is_dir() {
            let (b, f) = tree_size(&e.path());
            bytes += b;
            files += f;
        } else if meta.is_file() {
            bytes += meta.len();
            files += 1;
        }
    }
    (bytes, files)
}

fn is_real_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_dir())
}

/// Production entry point: the download goes through the app's single [`SpeechService`].
pub fn run_m3(settings: &SettingsOn<'_>, app_support: &Path, speech: &SpeechService) -> M3Report {
    run_m3_with(settings, app_support, &mut |id| speech.download(id))
}

/// M3 with an injectable download starter (called at most once).
pub fn run_m3_with(settings: &SettingsOn<'_>, app_support: &Path, start_download: &mut dyn FnMut(&'static str)) -> M3Report {
    if settings.whisper_removed() {
        return M3Report::default();
    }
    let log = kit_platform::log::Logger::new("migration");
    let mut report = M3Report { ran: true, ..M3Report::default() };

    report.had_voice = had_voice(settings.whisper_model_legacy().as_deref(), app_support);
    let selection = if report.had_voice { Selection::Model(catalog::default_id()) } else { Selection::Off };
    settings.set_speech_model(selection.raw());
    report.selection = Some(selection);

    let models = app_support.join("models");
    let whisper = whisper_dir(app_support);
    if fs::symlink_metadata(&whisper).is_ok() {
        if is_real_dir(&models) && is_real_dir(&whisper) {
            let (bytes, files) = tree_size(&whisper);
            match fs::remove_dir_all(&whisper) {
                Ok(()) => {
                    report.removed_whisper_dir = true;
                    report.freed_bytes = bytes;
                    report.removed_files = files;
                }
                Err(e) => log.error(&format!("M3: removing models/whisper failed: {e}")),
            }
        } else {
            report.skipped_not_real_dir = true;
        }
    }

    settings.remove_whisper_model_legacy();
    settings.set_whisper_removed(true);
    if let Selection::Model(id) = selection {
        start_download(id);
        report.download_started = Some(id);
    }
    log.notice(&format!(
        "M3: had_voice={} selection={} download={:?} whisper_removed={} files={} freed_bytes={} skipped_link={}",
        report.had_voice,
        selection.raw(),
        report.download_started,
        report.removed_whisper_dir,
        report.removed_files,
        report.freed_bytes,
        report.skipped_not_real_dir
    ));
    report
}

/// For migration M2 (Chinese UI → English): a former Chinese UI pins TinyASR to auto-detect
/// (Ember parity, spec 04 §8 step 2) unless the user already chose a recognition language.
pub fn pin_auto_language_for_former_chinese(settings: &SettingsOn<'_>) {
    if !settings.defaults().contains(sage_core::keys::SPEECH_LANGUAGE)
        || settings.speech_language() == values::SPEECH_LANGUAGE_INTERFACE
    {
        settings.set_speech_language(SpeechLanguage::Auto.raw());
    }
}

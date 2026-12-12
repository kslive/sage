//! Sage-side configuration of `kit-asr` (specs/04 §6.3, decisions «Speech»): model root and the
//! TinyASR helper. App identity (bundle id, dirs, temp prefix) is installed by the app via
//! `kit_platform::identity`; everything here is derived from the root the app passes.

use std::path::{Path, PathBuf};

use kit_asr::{AsrConfig, ModelLocations, TinyAsrHelper};

/// The TinyASR helper mirrored to Sage's own GitHub prerelease `tinyasr-1.7.1` (no `.zip`/`.sha256`
/// assets, so 1.x updaters never see it). Byte-identical to Ember's v1.7.1 asset: same sha256 and size.
/// The sha must never appear in a Sage app release body (1.x reads the first 64-hex run there).
pub const SAGE_TINYASR_HELPER: TinyAsrHelper = TinyAsrHelper {
    url: "https://github.com/kslive/sage/releases/download/tinyasr-1.7.1/sage-tinyasr-macos-arm64",
    file_name: "sage-tinyasr-macos-arm64",
    sha256: TinyAsrHelper::EMBER_V1_7_1.sha256,
    size_bytes: TinyAsrHelper::EMBER_V1_7_1.size_bytes,
};

/// Helper of a flavor: prod = Sage's mirror; dev builds use Ember's v1.7.1 asset (decision: allowed
/// until the Sage prerelease is published).
pub fn helper(is_dev: bool) -> TinyAsrHelper {
    if is_dev { TinyAsrHelper::EMBER_V1_7_1 } else { SAGE_TINYASR_HELPER }
}

/// `<app_support>/models/{tinyasr,gigaam}/<id>` next to Sage's `models/llm` (and 1.x `models/whisper`).
pub fn asr_config(app_support: &Path, is_dev: bool) -> AsrConfig {
    AsrConfig { locations: ModelLocations::rooted(app_support), tinyasr_helper: helper(is_dev), download_base: None }
}

/// `<app_support>/models/whisper` — the 1.x Whisper folder migration M3 removes.
pub fn whisper_dir(app_support: &Path) -> PathBuf {
    app_support.join("models").join("whisper")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_pins_match_ember_asset() {
        assert_eq!(SAGE_TINYASR_HELPER.sha256.len(), 64);
        assert_eq!(SAGE_TINYASR_HELPER.size_bytes, Some(1_957_440));
        assert!(SAGE_TINYASR_HELPER.url.starts_with("https://github.com/kslive/sage/releases/download/"));
        assert!(SAGE_TINYASR_HELPER.url.ends_with(SAGE_TINYASR_HELPER.file_name));
        assert_eq!(helper(true), TinyAsrHelper::EMBER_V1_7_1);
        let c = asr_config(Path::new("/tmp/x"), false);
        assert_eq!(
            c.locations.model_dir(kit_asr::TranscriptionCatalog::GIGAAM_ID).unwrap(),
            Path::new("/tmp/x/models/gigaam/gigaam-v3-rnnt")
        );
        assert_eq!(whisper_dir(Path::new("/tmp/x")), Path::new("/tmp/x/models/whisper"));
    }
}

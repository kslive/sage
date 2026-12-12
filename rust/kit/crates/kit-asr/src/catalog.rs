//! Speech model catalog, download state and typed errors owned by kit-asr (ported from ember-rs
//! `ember-core::models` — only what the recognizer service needs; UI grouping, badges and
//! localization keys stay in the app).

/// Speech-to-text backend a transcription model runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TranscriptionEngine {
    /// GigaAM v3 via sherpa-onnx, Russian only, runs on every Mac.
    GigaAM,
    /// Compact local recognition for English, Russian and Ukrainian (arm64-only helper).
    TinyASR,
}

/// A downloadable speech-to-text model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TranscriptionModelSpec {
    /// Stable id: persisted by the app and used as the model folder name.
    pub id: &'static str,
    pub display_name: &'static str,
    /// Approximate download size; also the denominator of the download progress.
    pub size_mb: u64,
    pub ram_hint_gb: u64,
    pub engine: TranscriptionEngine,
}

impl TranscriptionModelSpec {
    /// `size_mb × 10⁶` — the estimated transfer size.
    pub fn size_bytes(&self) -> u64 {
        self.size_mb * 1_000_000
    }
}

pub struct TranscriptionCatalog;

impl TranscriptionCatalog {
    pub const TINY_ASR_ID: &'static str = "tinyasr-en-ru-uk";
    pub const GIGAAM_ID: &'static str = "gigaam-v3-rnnt";

    /// Sorted by size, ascending.
    pub const ALL: &'static [TranscriptionModelSpec] = &[
        TranscriptionModelSpec {
            id: Self::TINY_ASR_ID,
            display_name: "tinyasr",
            size_mb: 37,
            ram_hint_gb: 1,
            engine: TranscriptionEngine::TinyASR,
        },
        TranscriptionModelSpec {
            id: Self::GIGAAM_ID,
            display_name: "GigaAM v3",
            size_mb: 230,
            ram_hint_gb: 1,
            engine: TranscriptionEngine::GigaAM,
        },
    ];

    pub fn spec(id: &str) -> Option<&'static TranscriptionModelSpec> {
        Self::ALL.iter().find(|m| m.id == id)
    }

    /// Engine of a catalog model; `None` for ids outside the catalog.
    pub fn engine(id: &str) -> Option<TranscriptionEngine> {
        Self::spec(id).map(|s| s.engine)
    }

    /// Recommended model for this Mac: TinyASR on Apple Silicon; GigaAM on Intel Macs, where the
    /// arm64-only TinyASR helper cannot run.
    pub fn default_id() -> &'static str {
        if kit_platform::hw::is_apple_silicon() { Self::TINY_ASR_ID } else { Self::GIGAAM_ID }
    }

    /// The model can run on this Mac: TinyASR needs Apple Silicon, GigaAM runs everywhere.
    pub fn is_available(id: &str) -> bool {
        Self::engine(id) != Some(TranscriptionEngine::TinyASR) || kit_platform::hw::is_apple_silicon()
    }
}

/// The sherpa-onnx export of GigaAM v3 (RNN-T, Russian), downloaded file by file from HuggingFace.
pub struct GigaAMFiles;

impl GigaAMFiles {
    pub const REPO: &'static str = "csukuangfj/sherpa-onnx-nemo-transducer-giga-am-v3-russian-2025-12-16";

    /// Everything the recognizer needs; the model counts as downloaded only when all are present.
    pub const NAMES: [&'static str; 4] = ["encoder.int8.onnx", "decoder.onnx", "joiner.onnx", "tokens.txt"];

    pub fn url(name: &str) -> String {
        format!("https://huggingface.co/{}/resolve/main/{name}", Self::REPO)
    }
}

/// Byte progress of a running download (polled every 0.5 s, never steps back).
///
/// `done_bytes` = bytes of finished files + bytes written so far for the file in flight.
/// `total_bytes` = the catalog estimate ([`TranscriptionModelSpec::size_bytes`]; TinyASR: the
/// compressed transfer, GigaAM: all four files), raised to `done_bytes` if the estimate is low.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DownloadProgress {
    pub done_bytes: u64,
    pub total_bytes: u64,
}

impl DownloadProgress {
    /// `done / total`, capped at 0.99 (1.0 is only reached by the `Ready` state).
    pub fn fraction(&self) -> f64 {
        if self.total_bytes == 0 { 0.0 } else { (self.done_bytes as f64 / self.total_bytes as f64).min(0.99) }
    }
}

/// Download state of one catalog model.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelDownloadState {
    Absent,
    Downloading(DownloadProgress),
    Ready,
    Failed(AsrError),
}

/// Typed failures of the speech service. `Display` gives a plain English diagnostic; apps match
/// the variants to show their own localized copy (e.g. [`AsrError::NeedsAppleSilicon`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AsrError {
    /// TinyASR on an Intel Mac: its helper is arm64-only. Nothing is downloaded.
    NeedsAppleSilicon,
    /// The id is not in [`TranscriptionCatalog`].
    UnknownModel(String),
    /// A transfer or file operation failed (Foundation-style description).
    Download(String),
    /// The download finished but the model files are not all in place.
    Incomplete,
    /// sherpa-onnx could not create the GigaAM recognizer.
    GigaLoadFailed,
    /// The TinyASR helper failed during a file-mode transcription.
    TinyASR(String),
}

impl std::fmt::Display for AsrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AsrError::NeedsAppleSilicon => f.write_str("TinyASR needs a Mac with Apple Silicon"),
            AsrError::UnknownModel(id) => write!(f, "unknown speech model {id}"),
            AsrError::Download(m) => f.write_str(m),
            AsrError::Incomplete => f.write_str("incomplete"),
            AsrError::GigaLoadFailed => f.write_str("gigaam load failed"),
            AsrError::TinyASR(m) => write!(f, "TinyASR: {m}"),
        }
    }
}

impl std::error::Error for AsrError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_engine_mapping() {
        assert_eq!(TranscriptionCatalog::engine("gigaam-v3-rnnt"), Some(TranscriptionEngine::GigaAM));
        assert_eq!(TranscriptionCatalog::engine(TranscriptionCatalog::TINY_ASR_ID), Some(TranscriptionEngine::TinyASR));
        assert_eq!(TranscriptionCatalog::engine("openai_whisper-large-v3_turbo"), None);
        assert_eq!(TranscriptionCatalog::engine("unknown-id"), None);
        assert_eq!(GigaAMFiles::NAMES.len(), 4);
        assert!(TranscriptionCatalog::ALL.windows(2).all(|w| w[0].size_mb <= w[1].size_mb));
    }

    #[test]
    fn default_and_availability_follow_the_cpu() {
        kit_platform::hw::with_apple_silicon(true, || {
            assert_eq!(TranscriptionCatalog::default_id(), TranscriptionCatalog::TINY_ASR_ID);
            assert!(TranscriptionCatalog::is_available(TranscriptionCatalog::TINY_ASR_ID));
        });
        kit_platform::hw::with_apple_silicon(false, || {
            assert_eq!(TranscriptionCatalog::default_id(), TranscriptionCatalog::GIGAAM_ID);
            assert!(!TranscriptionCatalog::is_available(TranscriptionCatalog::TINY_ASR_ID));
            assert!(TranscriptionCatalog::is_available(TranscriptionCatalog::GIGAAM_ID));
        });
    }

    #[test]
    fn progress_fraction_is_capped() {
        assert_eq!(DownloadProgress::default().fraction(), 0.0);
        assert_eq!(DownloadProgress { done_bytes: 50, total_bytes: 100 }.fraction(), 0.5);
        assert_eq!(DownloadProgress { done_bytes: 100, total_bytes: 100 }.fraction(), 0.99);
        assert_eq!(GigaAMFiles::url("tokens.txt"), format!("https://huggingface.co/{}/resolve/main/tokens.txt", GigaAMFiles::REPO));
    }

    #[test]
    fn errors_display_plain_diagnostics() {
        assert_eq!(AsrError::TinyASR("exit 3".into()).to_string(), "TinyASR: exit 3");
        assert_eq!(AsrError::UnknownModel("x".into()).to_string(), "unknown speech model x");
        assert!(AsrError::NeedsAppleSilicon.to_string().contains("Apple Silicon"));
    }
}

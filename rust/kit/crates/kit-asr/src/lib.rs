//! Speech recognition: TinyASR subprocess and GigaAM (sherpa-onnx), model catalog and downloads,
//! file-mode and live (TinyASR stream) decoding. Ported from ember-rs `ember-asr` without its
//! app couplings: model root, TinyASR helper, selected model and languages are injected by the
//! app; errors are typed ([`AsrError`]) for the app to localize. Public API: `API.md`.

mod audio_file;
mod cancel;
mod catalog;
mod diag;
mod filters;
mod giga;
mod native_work;
mod segment;
mod service;

pub mod tinyasr;
pub mod tinyasr_live;

pub use audio_file::load_samples_16k;
pub use catalog::{
    AsrError, DownloadProgress, GigaAMFiles, ModelDownloadState, TranscriptionCatalog, TranscriptionEngine,
    TranscriptionModelSpec,
};
pub use giga::{GigaChunk, GigaUtterance};
pub use native_work::has_in_flight_work;
pub use segment::TranscriptSegment;
pub use service::{AsrConfig, Listener, ModelLocations, Pass, TranscriptionEvent, TranscriptionService, TranscriptionStatus};
pub use tinyasr::{TinyASRError, TinyAsrHelper};
pub use tinyasr_live::{TinyASRLiveStream, TinyASRLiveUpdate};

# kit-asr — API (for app agents)

Local speech recognition ported from ember-rs `ember-asr` (Swift `Modules/Services/Transcription/*`).
Engines: TinyASR (en/ru/uk, arm64-only helper) and GigaAM v3 (ru, every Mac). Blocking calls
(`ensure_loaded`, `transcribe_*`, `TinyASRLiveStream::push`): **never call them on the main thread**.
The crate reads no preferences and owns no app paths: everything app-specific is a parameter.

Build: links sherpa-onnx statically from `SHERPA_ONNX_LIB_DIR` (set in `kit-rs/.cargo/config.toml`
→ `~/Library/Caches/kit-rs/sherpa-1.13.2/lib`), prepared by `crates/kit-asr/scripts/prepare-sherpa-libs.sh`
(sha256-pinned libs, idempotent, stamp `lib/.kit-sherpa-sha256`).

## Setup

```rust
use kit_asr::{AsrConfig, ModelLocations, TinyAsrHelper, TranscriptionService};

let config = AsrConfig {
    // <root>/models/{tinyasr,gigaam}/<id>; e.g. kit_platform::paths::app_support()
    locations: ModelLocations::rooted(app_support_dir),
    // TinyASR helper: the app chooses (kit has no default). Ember's sha-pinned v1.7.1 asset:
    tinyasr_helper: TinyAsrHelper::EMBER_V1_7_1,
    // Test seam only: Some("http://127.0.0.1:<port>") fetches every model file from `{base}/{file name}`.
    download_base: None,
};
// selected = the app's persisted model id; if TinyASR + weights cached → helper upgrade download starts.
let service = TranscriptionService::new(config, Some(selected_id));
```

- `ModelLocations::rooted(root)`, `.root()`, `.model_dir(id) -> Option<PathBuf>` (None outside the catalog).
- `TinyAsrHelper { url, file_name, sha256, size_bytes: Option<u64> }` (all `&'static str`): download URL,
  installed file name (= spawned executable), pins. `TinyAsrHelper::EMBER_V1_7_1` = `kslive/ember`
  release v1.7.1 `ember-tinyasr-macos-arm64` (sha 0f5513a9…, 1,957,440 bytes). Weights (model + VAD)
  are upstream `dkaraush/tinyasr` files pinned in the crate (`tinyasr::weight_assets()`).

## TranscriptionService (`Clone + Send + Sync`)

| call | notes |
|---|---|
| `status() -> TranscriptionStatus { Idle, Loading, Ready, Error(AsrError) }` | |
| `states() -> HashMap<String, ModelDownloadState>` | keyed by catalog id |
| `set_listener(Arc<dyn Fn(TranscriptionEvent)>)` | `TranscriptionEvent::{Status(s), States(map)}`; fired under the service lock → hop to main, never call the service from it |
| `is_ready()`, `loaded_model()`, `config()`, `locations()` | |
| `refresh_states()`, `is_downloaded(id)`, `is_downloading()` | |
| `start_download(id)` / `cancel_download(id)` / `cancel_all_downloads()` / `delete(id)` | non-blocking (own thread); cancel deletes a partial GigaAM dir, never an installed TinyASR dir |
| `ensure_loaded(id)` | blocks until loaded / failed / superseded; downloads on first use |
| `unload()` | frees the recognizer (GigaAM ~hundreds of MB) |
| `transcribe_samples(&[f32], language: Option<&str>, pass: Pass) -> Vec<TranscriptSegment>` | 16 kHz mono, loaded model; `language` = TinyASR code `en`/`ru`/`uk` (`None`/other = auto; GigaAM ignores it). TinyASR helper failure → empty + `status = Error(TinyASR(msg))` |
| `make_tinyasr_live_stream(language: Option<&str>, start_language: &str) -> Result<Option<TinyASRLiveStream>, TinyASRError>` | `Ok(None)` if TinyASR is not loaded; `start_language` = UI language code (unsupported → `en`) |
| `transcribe_url(&Path, language: Option<&str>)` | any AVAudioFile, resampled to 16 kHz; `Pass::Final` |
| `request_abort()` / `clear_abort()` / `abort_requested()` | honored only by `Pass::FinalInterruptible` |
| `TranscriptionService::has_in_flight_work()` / `kit_asr::has_in_flight_work()` | quit drain: poll until false before `exit` (ONNX static destructors) |
| static: `clean_text`, `has_speech`, `is_hallucination`, `collapse_repeats`, `giga_chunks`, `giga_utterances` | text/chunk helpers |

`Pass::{Live (TinyASR beam 1), Final (beam 4), FinalInterruptible (beam 4 + request_abort)}`.

## Catalog, states, errors

- `TranscriptionCatalog::{TINY_ASR_ID = "tinyasr-en-ru-uk", GIGAAM_ID = "gigaam-v3-rnnt", ALL, spec(id), engine(id) -> Option<TranscriptionEngine>, default_id() /* TinyASR on Apple Silicon, else GigaAM */, is_available(id) /* TinyASR needs Apple Silicon */}`.
- `TranscriptionModelSpec { id, display_name, size_mb, ram_hint_gb, engine }`, `.size_bytes()`; `TranscriptionEngine::{GigaAM, TinyASR}`.
- `GigaAMFiles::{REPO, NAMES, url(name)}`.
- `ModelDownloadState::{Absent, Downloading(DownloadProgress), Ready, Failed(AsrError)}`.
- `DownloadProgress { done_bytes, total_bytes }`, `.fraction()` (≤ 0.99). `done_bytes` = finished files +
  in-flight bytes, polled every 0.5 s, never steps back; `total_bytes` = catalog estimate (TinyASR 37 MB
  compressed transfer, GigaAM 230 MB), raised to `done_bytes` if exceeded. Speed = UI deltas.
- `AsrError::{NeedsAppleSilicon, UnknownModel(id), Download(msg), Incomplete, GigaLoadFailed, TinyASR(msg)}`
  (`Display` = plain English diagnostic; the app localizes by variant). TinyASR on Intel:
  `start_download` → `Failed(NeedsAppleSilicon)`, `ensure_loaded` → `Error(NeedsAppleSilicon)`, nothing written.
  Non-catalog ids: `is_downloaded` false, `start_download` no-op, `ensure_loaded` → `Error(UnknownModel)`.
- `TranscriptSegment { id /* uppercase UUID */, text, start_seconds, end_seconds }`, `TranscriptSegment::new(text, start, end)`.

## TinyASR (`kit_asr::tinyasr`, `TinyASRLiveStream`)

`assets(&helper)` (helper, model, VAD), `weight_assets()`, `installed(dir, &helper)`,
`has_cached_weights(dir)`, `reuse_verified`, `prepare`, `segments(output, duration)`,
`live_updates(output, duration)`, `supported_language`, `model_arguments(dir, language, beam)`,
`live_stream(dir, &helper, language, start_language)`, `transcribe(samples, language, dir, &helper, beam, stopped)`
(file mode; temp dir `$TMPDIR/<identity temp_prefix or "kit">-tinyasr-<UUID>`).
`TinyASRLiveStream::{new(exe, args), push(&[f32]) (≤ 5120 samples, blocking ≤ 8 s), stop(), pcm_frame}`;
`TinyASRLiveUpdate { committed, partial }` (empty partial clears the provisional line). Feed every
captured sample once (Ember cadence: 3200-sample blocks every 100 ms); there is no end-of-stream flush —
the last provisional text is final only after a file-mode pass.

## Audio

`kit_asr::load_samples_16k(&Path) -> Vec<f32>` — AVAudioConverter path, bit-identical to Swift.

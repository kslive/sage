# kit-asr — porting notes (Transcription part)

## kit changes vs ember-asr (Sage 2.0 P0; spec sage-rs 04-speech §6.3)

All six Ember couplings are cut; the crate reads no preferences and knows no app paths/strings.

1. **No prefs reads.** `SettingsStore::current_whisper_model_id()` / `current_tiny_asr_language()`
   are gone: `transcribe_samples(samples, language: Option<&str>, pass: Pass)`,
   `transcribe_url(path, language)`, `make_tinyasr_live_stream(language, start_language)`; the model
   is whatever the app passed to `ensure_loaded(id)`. The Ember `meeting_id` argument is gone too
   (segments carry no owner id; see 7).
   `interruptible: bool` became `Pass::{Live, Final, FinalInterruptible}` so a non-interruptible
   final decode can still use TinyASR beam 4 (spec 04 §7.4 step 3); Ember's `true` = `FinalInterruptible`,
   `false` = `Live`, its `transcribe_url` = `Final`.
2. **No Whisper migration.** `migration.rs` (`drop_whisper`, `ember.whisperRemoved`) stays in Ember.
   `TranscriptionService::new()` / `Default` / `with_locations` are replaced by
   `TranscriptionService::new(AsrConfig, selected_model: Option<&str>)`; the TinyASR helper-upgrade
   on init now keys off the passed `selected_model` instead of `ember.whisperModel`.
3. **Paths only via injected `ModelLocations::rooted(root)`** (`<root>/models/{tinyasr,gigaam}/<id>`).
   `ModelLocations::standard()` and the `kit_platform::paths::{gigaam_dir, tinyasr_dir}` /
   `app_support()` fallbacks are removed; `app_support()` → `root()`.
4. **No `AppLanguage`.** Languages are plain codes (`en`/`ru`/`uk`, `None` = auto; `start_language`
   = the app's UI language code). `tinyasr::supported_language` is public for normalisation.
5. **No `LocalizedStrings`.** `needs_apple_silicon_message()` is gone; errors are typed:
   `TranscriptionStatus::Error(AsrError)` and `ModelDownloadState::Failed(AsrError)` with
   `AsrError::{NeedsAppleSilicon, UnknownModel, Download, Incomplete, GigaLoadFailed, TinyASR}`.
   `Display` keeps Ember's raw strings ("unknown speech model …", "gigaam load failed",
   "incomplete", "TinyASR: …", Foundation download texts); the app localizes by variant.
6. **TinyASR helper injected.** `AsrConfig.tinyasr_helper: TinyAsrHelper { url, file_name, sha256,
   size_bytes }`; kit has no default. Ember's asset is offered as the documented constant
   `TinyAsrHelper::EMBER_V1_7_1` (`kslive/ember` v1.7.1, `ember-tinyasr-macos-arm64`) — Sage's open
   question (mirror to a `kslive/sage` release vs. keep Ember's URL) is decided by the app's config.
   The upstream weights (`dkaraush/tinyasr` @5ee3fa3, model + VAD) stay pinned in the crate
   (`weight_assets()`); `assets()/installed()` take the helper. TinyASR temp dirs use the identity
   `temp_prefix` (`kit` when no identity is installed).
7. **kit-owned types replace ember-core:** `TranscriptSegment { id, text, start_seconds, end_seconds }`
   (no `meeting_id`, no `source` — those were meeting concepts), `TranscriptionCatalog`,
   `TranscriptionModelSpec` (`size_mb`/`ram_hint_gb` now `u64`, `+size_bytes()`), `TranscriptionEngine`,
   `GigaAMFiles`, `ModelDownloadState`, `DownloadProgress`, `AsrError`. Dropped from the catalog:
   `groups()` / `badge()` / `ModelBadge` (UI localization keys — app side).
8. **Honest progress:** `ModelDownloadState::Downloading(DownloadProgress { done_bytes, total_bytes })`
   instead of a bare fraction; same 0.5 s poll, monotonic, `fraction()` capped at 0.99; `total_bytes`
   = catalog estimate (raised to `done_bytes` if exceeded).
9. **Dropped (meeting-only, stay in ember-asr):** `live.rs` (`run_live_loop`, `LiveHost`,
   `advance_live`/`LiveState` — need ember-core `LiveMerge`/`TranscriptMerge` and two capture
   channels), `final_pass.rs` (mic/system concurrent passes, `choose_final`, `tinyasr_error_toast`),
   their local `peak`/`leading_silence`/`SILENCE_PEAK` copies (use kit-audio `AudioLevel`).
   `Cancel`/`CancelHandler` are crate-private now (only the live loops exposed them).
   Kept because generic and cheap: `transcribe_url`, the text filters, `giga_chunks/giga_utterances`.
10. Tests: unit tests ported (Intel/non-catalog/listener/fresh-root service tests rewritten without
   prefs); `tests/engines.rs` needs lab models/audio → `#[ignore]`, fixture dir `$KIT_ASR_LAB`
   (no default path), bless env `KIT_ASR_BLESS`; goldens unchanged.

## Ember 2.0 history: Whisper removed

Catalog = TinyASR + GigaAM; `TranscriptionCatalog::engine` → `Option` (no "unknown id = Whisper"
fallback). Whisper-only Swift surface removed (`decodeOptions`, `strict`, `TranscriptionStatus.transcribing`).
Only English, Russian and Ukrainian speech can be transcribed.

## Verification against Swift (Ember's lab `$HOME/ember-rs-lab/Transcription/`, not present on this Mac at extraction time — point `$KIT_ASR_LAB` at a copy)

- `swiftref/load16k.swift` = verbatim `loadSamples16k`; Rust `load_samples_16k` gives the same sample
  count and bit pattern hash (`tests/golden/load16k.txt`, 16 kHz and 22.05 kHz inputs).
- `swiftref/writewav.swift` = verbatim `TinyASR.writeWAV`; the Rust writer produces the identical file
  (sha256 in `audio_file::tests`). TinyASR then runs the same downloaded binary with identical arguments
  → identical output by construction; outputs recorded in `tests/golden/tinyasr_{file,stream}.txt`.
- `swiftref/main.swift` = Ember's GigaAM config + `SherpaOnnxAPI.swift` + verbatim
  `gigaChunks/gigaUtterances/filters`, linked against Ember's libs. `tests/golden/gigaam.txt` is that
  Swift output; the Rust service reproduces it byte-for-byte (ru, en, 32.7 s chunked, 22.05 kHz).
- Fixtures: `say` WAVs (Milena/Samantha) in `audio/`, model copies in `appsupport/models/…`.

## sherpa-onnx linking

- Ember links willwade `sherpa-onnx-spm` 1.13.16 (`Package.resolved` rev 45fc962) whose binary
  targets are sherpa-onnx 1.13.2 + onnxruntime xcframeworks (sha256 62de3c14…, 38bc65b3…).
- k2-fsa's own `sherpa-onnx-v1.13.2-osx-arm64-static-lib` (what `sherpa-onnx-sys` downloads) gives a
  40 ms different utterance end on `long_ru.wav` (verified: Swift code + k2-fsa libs = that diff).
  So `scripts/prepare-sherpa-libs.sh` repackages Ember's exact `.a` files under the 13 library names
  `sherpa-onnx-sys =1.13.2` links (11 empty archives) and `SHERPA_ONNX_LIB_DIR` points at them.
  Default output `~/Library/Caches/kit-rs/sherpa-1.13.2/lib`, stamp `lib/.kit-sherpa-sha256` (the
  script exits immediately when the stamp matches — no download).
- Only `sherpa-onnx-sys` is used (not the high-level `sherpa-onnx` crate): its `get_result` goes
  through JSON and its config defaults differ from the Swift wrapper (NULL vs `""` strings,
  `hotwords_score` 0.0). `SherpaOnnxGetOfflineStreamResult` / `DestroyOfflineRecognizerResult` are
  declared locally (present in the C library, missing from the -sys bindings) and read like Swift.

## GigaAM recognizer config — field by field (`giga::recognizer_config`)

Swift: `TranscriptionService.swift:341-353` + wrapper defaults in `Vendor/SherpaOnnxAPI.swift`.
Every string is a non-NULL C string like Swift's `toCPointer`.

| field | Swift | Rust |
|---|---|---|
| feat_config.sample_rate / feature_dim | 16000 / 64 | 16000 / 64 |
| model.transducer.encoder/decoder/joiner | `<dir>/encoder.int8.onnx`, `decoder.onnx`, `joiner.onnx` | same |
| model.paraformer/nemo_ctc/tdnn/dolphin/zipformer_ctc/wenet_ctc/omnilingual/medasr/fire_red_asr_ctc .model | "" | "" |
| model.whisper | enc "", dec "", language "", task "transcribe", tail_paddings -1, token/segment timestamps 0/0 | same |
| model.tokens | `<dir>/tokens.txt` | same |
| model.num_threads / debug | 4 / 0 | 4 / 0 |
| model.provider / model_type / modeling_unit | "cpu" / "nemo_transducer" / "cjkchar" | same |
| model.bpe_vocab / telespeech_ctc | "" / "" | same |
| model.sense_voice | model "", language "", use_itn 0 | same |
| model.moonshine | 5 × "" | same |
| model.fire_red_asr | "" / "" | same |
| model.canary | "", "", src "en", tgt "en", use_pnc 1 | same |
| model.funasr_nano | 4 × "", system "You are a helpful assistant.", user "语音转写：", max_new_tokens 512, temperature 1e-6, top_p 0.8, seed 42, language "", itn 1, hotwords "" | same |
| model.qwen3_asr | 4 × "", max_total_len 512, max_new_tokens 128, temperature 1e-6, top_p 0.8, seed 42, hotwords "" | same |
| model.cohere_transcribe | "", "", language "", use_punct 1, use_itn 1 | same |
| lm_config | model "", scale 1.0 | same |
| decoding_method / max_active_paths | "greedy_search" / 4 | same |
| hotwords_file / hotwords_score | "" / 1.5 | same |
| rule_fsts / rule_fars / blank_penalty | "" / "" / 0.0 | same |
| hr | dict_dir "", lexicon "", rule_fsts "" | same |

## Quirks kept

- `loadSamples16k` never signals end-of-stream: the converter keeps its tail (ru16.wav 9.445 s →
  148,096 samples, not 151,121) — identical in Swift.
- `gigaUtterances` replaces `▁` although the GigaAM v3 vocabulary is characters (no-op, kept).
- Download progress: GigaAM polls `dirSize` + in-flight bytes, TinyASR finished-file + in-flight
  bytes, every 0.5 s against `size_mb·1e6`, never stepping back. `Failed(Incomplete)` when files are
  missing after a successful run. Cancel deletes the GigaAM dir, never the installed TinyASR dir.
- TinyASR binary upgrade on init when the app's selected model is TinyASR and the weights are cached
  (size match) — reuses sha-verified weights.
- `transcribe_samples` ignores `language` for GigaAM (Russian-only).
- Only `Pass::FinalInterruptible` honors `abort_requested`.
- Hallucination filter is not applied to TinyASR output (only `collapseRepeats`).

## Deviations (unavoidable)

- Added diagnostics (not in Swift): os_log category `transcription`, default level, public metadata
  only (sample counts, peaks, beam, language, abort flag, segment counts, error messages — never
  transcript text). Source: `src/diag.rs`.

- Swift `SherpaOnnxOfflineRecognizer` `fatalError`s on a NULL recognizer; Rust takes the Swift code's
  own `else` branch (`status = .error("gigaam load failed")`) instead of crashing.
- `@Published` → listener events emitted only when the value actually changed.
- Error strings: URL/Cocoa/Decoding errors use the Foundation `localizedDescription` texts for the
  codes Swift throws (`-1011`, `-1016`, "The data couldn’t be read…"); network errors come from
  `kit_platform::http` (NSURLSession's own description). Shown only in model cards/toasts.
- Swift `Task` cancellation → explicit crate-private `Cancel` tokens. Loads link their `Cancel` to
  an HTTP `CancelToken` (GigaAM files), and every post-await write re-checks cancellation under the
  state lock (Swift's `@MainActor` made "check `Task.isCancelled`, then write" atomic).
- `TinyASRLiveStream::push` blocks the calling thread (Swift used a private serial queue + await).

# sage-speech — API (W16 SageVoice)

Chat dictation for Sage 2.0 (specs/04 §7–§8): TinyASR (en/ru/uk, Apple Silicon) / GigaAM v3 (ru) over
`kit-asr` + `kit-audio`. UI (orb overlay, mic button, row mapping) lives in `sage_app::ui::voice`.

## Setup (SageShell)

```rust
let speech = SpeechService::new(sage_speech::asr_config(&kit_platform::paths::app_support(), identity.is_dev));
// M3 (SageUpdater, before any UI reads speech state):
sage_speech::migration::run_m3(&Settings, &app_support, &speech);
// quit drain: while speech.has_in_flight_work() { pump }
```
- `asr_config(app_support, is_dev)`: models in `<AS>/models/{tinyasr,gigaam}/<id>`; TinyASR helper = `SAGE_TINYASR_HELPER`
  (`kslive/sage` prerelease `tinyasr-1.7.1`, asset `sage-tinyasr-macos-arm64`, same sha/size as Ember v1.7.1) for prod,
  Ember's v1.7.1 asset for dev. The sha must never appear in a Sage app release body.
- `SpeechService::with_backends(config, SpeechPrefs::{App | Suite(Arc<Defaults>)}, SpeechBackends { recognizer, audio, permission, timing })`:
  `SpeechBackends::system()` (mic + TCC + kit recognizer), `SpeechBackends::fixture(FixtureSource::factory(samples, pace))` (recorded audio,
  permission granted — tests / live QA, never the microphone).

## SpeechService (`Clone`, one per app)

| call | notes |
|---|---|
| `available() -> bool` | mic button shown: selection ≠ off && model runs here && downloaded (cached kit states, no disk I/O) |
| `observe(Arc<dyn Fn()+Send+Sync>) -> SpeechObserver` | fires on download states / loader status / `sage.speech.model` / `sage.speech.language` changes, on the changing thread (maybe under the kit lock) → hop to main, then read getters. Drop = unsubscribe |
| `selection() / select(Selection::{Off, Model(id)})` | `sage.speech.model`; absent = `default_id()`; `off` persists; unknown ids read as Off |
| `language() / set_language(SpeechLanguage::{Interface, Auto, En, Ru, Uk})` | `sage.speech.language`; read at session start |
| `rows() -> SpeechRows { models: Vec<SpeechRow>, off_selected, language, voice_available }` | `SpeechRow { spec, recommended, available /*false = Intel TinyASR*/, selected, state: RowState }` |
| `RowState::{Absent, Downloading{done,total}, Ready, Failed(AsrError)}`, `.progress_label(lang)` | honest bytes in the UI language, «12,3 МБ / 37 МБ» / «12.3 MB / 37 MB» via `sage_core::formatting::progress`; `failure_text(&AsrError, lang)` |
| `download(id) / cancel(id) / delete(id)` | delete of the selected model falls back to another downloaded runnable model, else keeps the selection (mic hidden) |
| `start(lang, on: Arc<dyn Fn(VoiceEvent)+Send+Sync>) -> DictationHandle` | one session app-wide (a running one is cancelled); unavailable → `Phase(Off)` + inert handle |
| `mic_authorized()`, `cancel_dictation()`, `has_in_flight_work()`, `catalog()`, `states()`, `transcription()` | |

`DictationHandle::{confirm() /* ✓: stop, wait for the model if needed, final pass */, cancel() /* no final pass */, is_finished()}`.

`VoiceEvent::{Phase(VoicePhase), Level([f32; 7]), LiveText(String), Final(String) /* then Phase(Off) */, Error(VoiceError) /* then Phase(Off) */}`;
`VoiceError::{PermissionDenied, Microphone, NeedsAppleSilicon, ModelLoad, Recognition}` with `.toast() -> Key`, `.action() -> Option<(Key, url)>`
(«Open System Settings» → `MIC_PRIVACY_URL` for PermissionDenied).

## DictationModel (main thread, one per chat composer)

`start(&svc, input, deliver) -> bool`, `start_with(.., lang, ..)`, `toggle`, `confirm()`, `stop()`, `cancel() -> Option<String /*prefix to restore*/>`,
`handle(session, VoiceEvent) -> Vec<VoiceAction>`, `phase`, `levels`, `recording_start`, `live_text`, `timer_label(now)`, `shows_overlay()`.
`VoiceAction::{SetInput(String), Send(String) /* set + send now */, Toast { text: Key, error, action }}`.
`sage_app::ui::voice::VoiceController` wraps it with the main-thread hop and per-turn coalescing.

## Migration M3

`migration::run_m3(&SettingsOn, app_support, &SpeechService) -> M3Report { ran, had_voice, selection, download_started, removed_whisper_dir,
skipped_not_real_dir, freed_bytes, removed_files }`; `run_m3_with(.., &mut dyn FnMut(&'static str))`; `had_voice(stored, app_support)`;
`pin_auto_language_for_former_chinese(&SettingsOn)` (call from M2 when mapping `zh` → `en`).

## Testing

`sage_speech::testing::{FakeRecognizer, FakeHandle, install_giga, install_tiny, tone, update, fast_timing}` — scripted recognizer and
locally "installed" models for interaction tests (no microphone, no prompt, no network).

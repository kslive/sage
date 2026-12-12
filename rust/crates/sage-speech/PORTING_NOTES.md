# sage-speech — porting notes (W16 SageVoice)

Source: 1.1.0 `Projects/SpeechService/Sources/SpeechService.swift` (Whisper), the voice part of
`ChatFeature/Sources/ChatViewModel.swift:346-408`, `VoiceOrbOverlay.swift`; Ember 2.0 `ember-asr` live/final cadence.
Engine = `kit-asr` (TinyASR helper + GigaAM sherpa-onnx), capture = `kit-audio` (`MicCapture` + `AVAudioConverter` → 16 kHz mono).

## Kept from 1.1.0
- Phases `Off → Permission → Listening → Transcribing → Off`; overlay in every phase but Off; ✓/Return = transcribe and send
  immediately; ×/Esc = restore the typed text; `mergeVoiceText` (prefix + " " + transcript, no duplication); level = `min(1, rms × 8)`
  into a 7-bar shift register starting at 0.12; captures ≤ 1600 samples are empty; model unloaded after every session; one session app-wide.

## Deliberate fixes (spec 04 §2.7 / §11; listed in PLAN «Речь»)
1. Bug 1 — mic visibility follows downloads/deletes/selection live (`SpeechService::observe` + cached kit states), no relaunch.
2. Bug 2 — «off» persists (`sage.speech.model = off`).
3. Bug 3 — live text is computed AND shown in the overlay (TinyASR stream / GigaAM growing window), never written into the hidden composer.
4. Bug 4 — ✓ before the model is loaded waits for the load; the recorded audio is never dropped.
5. Bug 6 — an empty transcript never sends the pre-typed text; input keeps the prefix + «Didn't catch that» toast.
6. Bug 7 — cancel stops capture and the live stream (SIGTERM) and runs no final pass.
7. Bug 8 — denied permission / mic / load / decode failures end with a toast (denied: «Open System Settings»).
8. Bugs 5/9/10 — a missing model can't be started (availability check + typed load error, no crash); recognition language
   independent of the UI language (`interface` default), read at session start.
9. «Requesting microphone access…» is shown only when access is not granted yet (no flash on every tap).
10. Final-pass failure or empty final with non-empty live text → the live text is used.
11. Rule 8 decision: orb rings/breathing are `repeat_forever` Core Animation loops on transform/opacity only (render server, no
    relayout); Reduce Motion → static.

## Engine details
- TinyASR: live stream opened once the model is loaded; every captured sample pushed once in 3200-sample blocks per 100 ms tick
  (backlog first); fold = commits append, partial replaces (empty clears). Final pass = file mode, beam 4 (`Pass::FinalInterruptible`
  so a cancel during the final pass aborts it).
- GigaAM: whole-buffer re-decode at adaptive 1.8–4.0 s, skipped when the new audio peaks ≤ 0.02, stopped after 30 s of audio.
- Live/final text = cleaned segment texts joined with one space.
- M3: 1.1.0 `isValid` (size within [0.8, 1.15] × MiB catalog size) decides `had_voice`; `models/whisper` removed only when both
  `models` and `models/whisper` are real directories (links never followed; nested links removed, not followed).

## Verification
- `cargo test -p sage-speech`: catalog/config/session units, 20 dictation state-machine tests (fake recognizer + fixture audio),
  6 service tests (availability, rows, Intel, delete fallback), 10 M3 tests.
- `tests/engines.rs` (`--ignored`, `SAGE_SPEECH_LAB=<lab>`): one real download per model with honest progress (TinyASR 9 progress
  events 0 → 35.4/37 MB in 7.2 s; GigaAM 42 events → 225/230 MB in 21.7 s), then `say` WAV fixtures (`tests/fixtures/{ru,en,uk}.wav`)
  through the production session path → `tests/golden/*.txt`.
- `sage-app/tests/voice_ui.rs` (offscreen): overlay snapshots, mic → overlay → live text → Return → Send, Esc → restore, ≤ 30 Hz
  updates, render cost, CA loops never re-render. SwiftUI comparison of the 1.1.0 overlay: lab-only Swift renderer
  (`VoiceOrbOverlay.swift` + DesignSystem modules), 0.7–1.0 % px diff (shadow glow + text line-box offsets, engine-level).

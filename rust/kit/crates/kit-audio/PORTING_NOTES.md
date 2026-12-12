# kit-audio — porting notes

## kit changes vs ember-audio (Sage 2.0 P0; spec sage-rs 05-architecture §3, 04-speech §6.1)

- **Mic-only subset.** Kept: `mic.rs` (`MicCapture`), `av.rs` (`Format`/`PcmBuffer`/`Converter`/`AudioFile`,
  host-time helpers), `level.rs`, `permission.rs`, `devices.rs` (+ `AudioDeviceMonitor`).
- **Dropped (meeting recorder, stays in ember-audio):** `engine.rs` (`RecordingEngine`: CAF files under
  Ember's recordings dir, `ember.micDevice` pin, system tap, live 16 kHz timeline, mic queue
  `com.kslff.ember.mic`), `tap.rs` (`SystemAudioTap`, process-tap aggregate), `calldetect.rs`
  (`CallDetectService`, own-app filter by Ember bundle id), `mixer.rs` (`AudioMixer`, m4a mixdown),
  `timeline.rs` (`LiveTimeline`), and the crate-level `should_log_cycle`/`level_summary` diagnostics
  and `av::number_settings` they used. Dictation (Sage) uses `MicCapture` + `Converter` directly
  (spec 04 §6.1/§7.4); `RecordingEngine` is meeting-specific.
- No ember-core, no prefs reads, no Ember queue labels/bundle ids. Dependencies trimmed
  (`objc2-app-kit`, `objc2-core-foundation` were only used by the dropped modules).
- Tests: `level`/`devices` unit tests ported (device enumeration only reads CoreAudio properties —
  no capture, no prompt). New `av` tests replace the engine's synthetic chain coverage of the kept
  wrappers: `PcmBuffer` round trip, streaming 48 kHz stereo → 16 kHz mono `Converter`, `AudioFile`
  write/read-back. Live mic capture and TCC prompts are not exercised (rule: no permission prompts).

## Quirks kept as-is
- Mic: AUHAL HALOutput only, no hog mode / nominal-rate change, client format only on output scope
  bus 1, output bus disabled; device = given id → default input; device-lost listener on the main queue.
- Converters: AVAudioConverter, one-shot input block then `.noDataNow` (streaming state kept).
  Ember's 16 kHz live capacity was `frames·16000/rate + 16`.
- `AudioDevices::is_real_hardware_input` excludes ALL aggregates (private tap aggregates and user ones).
- `AudioDevicesModel` (SwiftUI ObservableObject) is not ported: the app reloads
  `AudioDevices::inputs()/outputs()` on `AudioDeviceMonitor` changes.

## Deliberate, behavior-neutral deviations
- The mic render target is a preallocated `AVAudioPCMBuffer` (4096 frames, regrown if a cycle needs
  more) instead of one allocation per callback.

## Not verifiable without permissions (verify in the bundled app)
Live AUHAL capture, device-lost handling, TCC prompts. Code reviewed line-by-line against
MicCapture.swift in ember-rs.

# kit-audio — API

Microphone-only subset of ember-rs `ember-audio` (Swift `Services/Audio/*`, `Core/Audio/*`): raw AUHAL
mic capture, AVFAudio wrappers (resampling = `AVAudioConverter`, bit-identical to Swift), levels,
mic permission, device enumeration + change monitor. Callbacks fire on audio/HAL threads or the main
queue as noted — hop to main with `kit_platform::main_thread::run_on_main` where needed.

## Mic capture (`kit_audio::MicCapture`)
```rust
let mut mic = MicCapture::new();
mic.on_buffer = Some(Arc::new(|buf: &PcmBuffer, host_time: u64| { /* RT thread: Float32 non-interleaved, device rate/channels */ }));
mic.on_device_lost = Some(Arc::new(|| { /* main queue: bound device died/unplugged */ }));
mic.start(None /* default input */ or Some(AudioDeviceID)) -> Result<(), MicError>; // MicError::{NoComponent, Format, Os(step, OSStatus)}
mic.is_running(); mic.format() -> Option<Format>; mic.stop();
```
- PASSIVE invariant: HALOutput only, never VoiceProcessingIO / hog mode / nominal-rate change; client
  format only on output scope bus 1; output bus disabled. `MicCapture` is `Send`, not `Sync`: drive it
  from one owner. The first start can block on the mic TCC prompt — check permission first.
- Dictation chain (Sage 04 §7.4): `MicCapture` → `Converter::new(&mic.format()?, &Format::float32(16000.0, 1)?)`
  → per buffer `convert_streaming(&out /* capacity frames·16000/rate + 16 */, buf)` → append `out.channel(0)`.

## Permission (`kit_audio::permission`)
`mic_authorized() -> bool` (no prompt) · `request_mic_permission() -> bool` (BLOCKING; may show the
system prompt; never call on the main thread; denied/restricted → false).

## AVFAudio wrappers (`kit_audio::av`)
`Format::{float32(rate, channels), from_asbd, sample_rate, channel_count, asbd}` ·
`PcmBuffer::{new(&fmt, capacity), unsafe no_copy(&fmt, abl), from_channels(&fmt, &[&[f32]]), format, frame_length, frame_capacity, set_frame_length, channel(c) -> Option<&[f32]>}` ·
`Converter::{new(&from, &to), output_format, convert_streaming(&out, &in) -> bool /* one-shot input + .noDataNow, state kept */, convert_eos(&out, &in) -> (ConvertStatus, bool)}` ·
`AudioFile::{create, create_float32, open, write, read /* may return fewer frames than capacity */, processing_format, file_format, length, frame_position}` ·
`seconds_for_host_time(u64)`, `host_time_for_seconds(f64)`.

## Devices (`kit_audio::AudioDevices`, `AudioDeviceMonitor`)
```rust
AudioDevices::{all, inputs, outputs, device_id_for_uid, is_real_hardware_input /* not an aggregate */,
               hardware_input_id(Option<&str>), resolve_pin(&[AudioDeviceInfo], Option<&str>, Option<AudioDeviceID>),
               default_input_id, default_output_id, default_input_uid, default_output_uid}
AudioDeviceInfo { id: u32, uid: String, name: String, has_input: bool, has_output: bool }
let mut m = AudioDeviceMonitor::new(); m.set_on_change(Some(Arc<dyn Fn()>)); m.start(); m.stop(); // fires on the main queue
```

## Levels (`kit_audio::AudioLevel`)
`AudioLevel::{rms, peak, meter /* min(1, 3·√rms) */, leading_silence(samples, threshold, lead_in), DEFAULT_LEAD_IN}`; `LEVEL_BARS = 15`.

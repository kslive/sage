//! Microphone capture (raw AUHAL input unit), AVFAudio format/buffer/converter wrappers, levels,
//! mic permission and device enumeration/monitoring.
//! Ported from ember-rs `ember-audio` (mic-only subset; see PORTING_NOTES). API: `API.md`.

pub mod av;
pub mod devices;
pub mod level;
pub mod mic;
pub mod permission;

pub use devices::{AudioDeviceID, AudioDeviceInfo, AudioDeviceMonitor, AudioDevices};
pub use level::{AudioLevel, LEVEL_BARS};
pub use mic::{MicCapture, MicError};

/// os_log logger (`Logger(subsystem:, category:)`), category as Swift: mic.
pub(crate) fn logger(category: &str) -> kit_platform::log::Logger {
    kit_platform::log::Logger::new(category)
}

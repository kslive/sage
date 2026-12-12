//! Timed recognizer output (ported from ember-rs `ember-core::TranscriptSegment`, without the
//! meeting id and capture-channel fields — callers tag segments themselves).

/// Swift `UUID().uuidString` (uppercase, hyphenated).
pub(crate) fn uuid_string() -> String {
    uuid::Uuid::new_v4().hyphenated().encode_upper(&mut uuid::Uuid::encode_buffer()).to_string()
}

/// One timed line of recognized speech. Times are seconds from the start of the decoded samples.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptSegment {
    /// Fresh uppercase UUID per segment (stable UI identity is the caller's business).
    pub id: String,
    pub text: String,
    pub start_seconds: f64,
    pub end_seconds: f64,
}

impl TranscriptSegment {
    pub fn new(text: impl Into<String>, start_seconds: f64, end_seconds: f64) -> TranscriptSegment {
        TranscriptSegment { id: uuid_string(), text: text.into(), start_seconds, end_seconds }
    }
}

/// Segment with a fresh id.
pub(crate) fn new_segment(text: &str, start: f64, end: f64) -> TranscriptSegment {
    TranscriptSegment::new(text, start, end)
}

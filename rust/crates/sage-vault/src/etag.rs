//! Content tags for optimistic concurrency (`write_atomic(.., expected)`), and the read result.

use std::fmt;
use std::fs::Metadata;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// `"<mtime_ns>-<len>-<xxh3 hex>"`. Two reads of an unchanged file give equal etags; any content
/// change gives a different one even when mtime and length collide (the hash).
#[derive(Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Etag(String);

impl Etag {
    pub(crate) fn compute(meta: &Metadata, bytes: &[u8]) -> Etag {
        let mtime_ns = meta.modified().ok().map_or(0, system_time_ns);
        Etag(format!("{mtime_ns}-{}-{:016x}", bytes.len(), xxhash_rust::xxh3::xxh3_64(bytes)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Content part (`len-hash`) only: equal when the bytes are equal regardless of mtime.
    pub fn content_part(&self) -> &str {
        self.0.split_once('-').map_or(&self.0, |(_, rest)| rest)
    }
}

impl From<String> for Etag {
    fn from(s: String) -> Self {
        Etag(s)
    }
}

impl fmt::Display for Etag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

pub(crate) fn system_time_ns(t: SystemTime) -> i128 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i128,
        Err(e) => -(e.duration().as_nanos() as i128),
    }
}

/// A note as read from disk (Swift `NoteDocument`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteText {
    pub text: String,
    pub etag: Etag,
    /// File modification date (Swift `modifiedAt`).
    pub modified: SystemTime,
}

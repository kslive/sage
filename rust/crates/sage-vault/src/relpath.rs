//! Canonical vault-relative paths (ARCHITECTURE §6.2).
//!
//! `'/'`-separated, no leading `'/'`, no `.`/`..` segments, every segment NFC. `""` = the vault root.
//! Construction is the first half of the sandbox: a `RelPath` can never name anything above the root;
//! [`crate::Vault::abs`] adds the symlink half.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};

use crate::VaultError;

/// APFS / HFS+ `NAME_MAX` (bytes of one path component).
pub const MAX_SEGMENT_BYTES: usize = 255;

#[derive(Clone, Eq, PartialEq, Hash, Ord, PartialOrd, Default)]
pub struct RelPath(String);

pub(crate) fn nfc(s: &str) -> String {
    match is_nfc_quick(s.chars()) {
        IsNormalized::Yes => s.to_owned(),
        _ => s.nfc().collect(),
    }
}

fn check_segment(seg: &str, whole: &str) -> Result<(), VaultError> {
    if seg == ".." {
        return Err(VaultError::InvalidPath(format!("'..' is not allowed: {whole}")));
    }
    if seg.contains('\0') {
        return Err(VaultError::InvalidPath("NUL in path".into()));
    }
    if seg.len() > MAX_SEGMENT_BYTES {
        return Err(VaultError::InvalidPath(format!("name longer than {MAX_SEGMENT_BYTES} bytes")));
    }
    Ok(())
}

impl RelPath {
    /// The vault root (`""`).
    pub fn root() -> RelPath {
        RelPath(String::new())
    }

    /// Validates and normalises `s`: leading/trailing/repeated `'/'` are dropped (a leading `'/'` means
    /// "from the vault root", as in the workspace block), `.` segments are dropped, `..` and NUL are
    /// rejected, every segment is NFC-normalised.
    pub fn new(s: &str) -> Result<RelPath, VaultError> {
        let mut out = String::with_capacity(s.len());
        for seg in s.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            check_segment(seg, s)?;
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(&nfc(seg));
        }
        Ok(RelPath(out))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// Parent folder; `None` for the root. A top-level entry's parent is the root.
    pub fn parent(&self) -> Option<RelPath> {
        if self.0.is_empty() {
            return None;
        }
        Some(match self.0.rfind('/') {
            Some(i) => RelPath(self.0[..i].to_owned()),
            None => RelPath::root(),
        })
    }

    /// `self/name`; `name` may contain `'/'` (each segment validated like [`RelPath::new`]).
    pub fn join(&self, name: &str) -> Result<RelPath, VaultError> {
        let tail = RelPath::new(name)?;
        Ok(self.join_rel(&tail))
    }

    pub fn join_rel(&self, tail: &RelPath) -> RelPath {
        match (self.0.is_empty(), tail.0.is_empty()) {
            (true, _) => tail.clone(),
            (_, true) => self.clone(),
            _ => RelPath(format!("{}/{}", self.0, tail.0)),
        }
    }

    /// Last segment (file or folder name with extension); `""` for the root.
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or("")
    }

    /// Name without the last extension (`"a.b.md"` → `"a.b"`); hidden names keep their dot.
    pub fn stem(&self) -> &str {
        let n = self.name();
        match n.rfind('.') {
            Some(i) if i > 0 => &n[..i],
            _ => n,
        }
    }

    /// Last extension without the dot, as written (`"Note.MD"` → `Some("MD")`).
    pub fn extension(&self) -> Option<&str> {
        let n = self.name();
        match n.rfind('.') {
            Some(i) if i > 0 && i + 1 < n.len() => Some(&n[i + 1..]),
            _ => None,
        }
    }

    /// `*.md`, case-insensitive (the tree rule, VaultService.swift:30).
    pub fn is_markdown(&self) -> bool {
        self.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
    }

    pub fn segments(&self) -> impl DoubleEndedIterator<Item = &str> {
        self.0.split('/').filter(|s| !s.is_empty())
    }

    /// Number of segments (root = 0, `"Work"` = 1, `"Work/a.md"` = 2).
    pub fn depth(&self) -> usize {
        if self.0.is_empty() { 0 } else { self.0.matches('/').count() + 1 }
    }

    /// Segment-wise prefix test (`"Work/U"` starts with `"Work"`, not with `"Wo"`). Everything starts with the root.
    pub fn starts_with(&self, prefix: &RelPath) -> bool {
        if prefix.0.is_empty() {
            return true;
        }
        self.0 == prefix.0 || (self.0.starts_with(&prefix.0) && self.0.as_bytes().get(prefix.0.len()) == Some(&b'/'))
    }

    /// Any segment starts with `'.'` (`.git`, `.obsidian`, `.trash`, dot-files).
    pub fn is_hidden(&self) -> bool {
        self.segments().any(|s| s.starts_with('.'))
    }

    /// Path of `self` relative to `base` when `self` is inside it.
    pub fn strip_prefix(&self, base: &RelPath) -> Option<RelPath> {
        if !self.starts_with(base) {
            return None;
        }
        if base.0.is_empty() {
            return Some(self.clone());
        }
        Some(RelPath(self.0[base.0.len()..].trim_start_matches('/').to_owned()))
    }

    /// Already-canonical string (built by this crate from validated pieces).
    pub(crate) fn from_canonical(s: String) -> RelPath {
        debug_assert!(RelPath::new(&s).map(|p| p.0 == s).unwrap_or(false), "not canonical: {s:?}");
        RelPath(s)
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RelPath({:?})", self.0)
    }
}

impl AsRef<str> for RelPath {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl TryFrom<&str> for RelPath {
    type Error = VaultError;
    fn try_from(s: &str) -> Result<Self, Self::Error> {
        RelPath::new(s)
    }
}

impl Serialize for RelPath {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for RelPath {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        RelPath::new(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> RelPath {
        RelPath::new(s).unwrap()
    }

    #[test]
    fn normalises_slashes_and_dots() {
        assert_eq!(p("/Work//U/./Meetings/").as_str(), "Work/U/Meetings");
        assert_eq!(p("").as_str(), "");
        assert_eq!(p("/").as_str(), "");
        assert_eq!(p("./").as_str(), "");
        assert!(p("/").is_root());
    }

    #[test]
    fn rejects_parent_segments_and_nul() {
        for bad in ["..", "../x.md", "Work/../../x", "a/..", "a\0b"] {
            assert!(matches!(RelPath::new(bad), Err(VaultError::InvalidPath(_))), "{bad}");
        }
        assert!(RelPath::new(&"x".repeat(256)).is_err());
        assert!(RelPath::new(&"x".repeat(255)).is_ok());
        // `...` is an ordinary name.
        assert_eq!(p("a/.../b").as_str(), "a/.../b");
    }

    #[test]
    fn nfc_normalises_each_segment() {
        let nfd = "Встре\u{0438}\u{0306}и/cafe\u{0301}.md"; // и + combining breve, e + combining acute
        let nfc = "Встреӥи/café.md";
        let _ = nfc;
        let a = p(nfd);
        let b = p("Встре\u{0439}и/caf\u{00e9}.md");
        assert_eq!(a, b);
        assert!(a.as_str().contains('\u{0439}'));
    }

    #[test]
    fn parent_name_stem_extension() {
        let x = p("Work/U/Meetings/2026-12-01 Планёрка.MD");
        assert_eq!(x.name(), "2026-12-01 Планёрка.MD");
        assert_eq!(x.stem(), "2026-12-01 Планёрка");
        assert_eq!(x.extension(), Some("MD"));
        assert!(x.is_markdown());
        assert_eq!(x.parent().unwrap().as_str(), "Work/U/Meetings");
        assert_eq!(p("a.md").parent().unwrap(), RelPath::root());
        assert_eq!(RelPath::root().parent(), None);
        assert_eq!(p(".hidden").stem(), ".hidden");
        assert_eq!(p(".hidden").extension(), None);
        assert_eq!(p("x.").extension(), None);
        assert_eq!(x.depth(), 4);
        assert_eq!(RelPath::root().depth(), 0);
    }

    #[test]
    fn starts_with_is_segment_wise() {
        assert!(p("Work/U").starts_with(&p("Work")));
        assert!(p("Work").starts_with(&p("Work")));
        assert!(!p("Workshop/a.md").starts_with(&p("Work")));
        assert!(p("x").starts_with(&RelPath::root()));
        assert_eq!(p("Work/U/a.md").strip_prefix(&p("Work")).unwrap().as_str(), "U/a.md");
        assert_eq!(p("Work").strip_prefix(&p("Work")).unwrap(), RelPath::root());
        assert_eq!(p("Workshop").strip_prefix(&p("Work")), None);
    }

    #[test]
    fn join_validates() {
        assert_eq!(p("Work").join("U/a.md").unwrap().as_str(), "Work/U/a.md");
        assert_eq!(RelPath::root().join("a.md").unwrap().as_str(), "a.md");
        assert!(p("Work").join("../x").is_err());
    }

    #[test]
    fn hidden_and_serde() {
        assert!(p("Work/.obsidian/x.json").is_hidden());
        assert!(!p("Work/x.md").is_hidden());
        let j = serde_json::to_string(&p("Work/a b.md")).unwrap();
        assert_eq!(j, "\"Work/a b.md\"");
        let back: RelPath = serde_json::from_str("\"/Work//a b.md\"").unwrap();
        assert_eq!(back.as_str(), "Work/a b.md");
        assert!(serde_json::from_str::<RelPath>("\"../x\"").is_err());
    }
}

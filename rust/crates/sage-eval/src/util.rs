//! Small deterministic helpers: stable hashing, a seeded PRNG, date extraction from note names.

use chrono::NaiveDate;

/// FNV-1a 64-bit: stable across runs, platforms and Rust versions (std's hasher is not).
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// SplitMix64 — tiny, seedable, good enough for synthetic text.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9e37_79b9_7f4a_7c15)
    }
    pub fn seeded(seed: &str) -> Rng {
        Rng::new(fnv1a(seed.as_bytes()))
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    /// Uniform in `0..n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
    /// Uniform in `lo..=hi`.
    pub fn range(&mut self, lo: usize, hi: usize) -> usize {
        lo + self.below(hi - lo + 1)
    }
    pub fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }
    pub fn chance(&mut self, num: u64, den: u64) -> bool {
        self.next_u64() % den < num
    }
}

/// Date encoded in a note file stem: `YYYY-MM-DD…` prefix, `DD.MM.YYYY`, or `DD.MM.YY`.
pub fn date_in_name(stem: &str) -> Option<NaiveDate> {
    let b = stem.as_bytes();
    let digits = |r: std::ops::Range<usize>| r.clone().all(|i| b.get(i).is_some_and(u8::is_ascii_digit));
    let num = |r: std::ops::Range<usize>| stem.get(r).and_then(|s| s.parse::<u32>().ok());
    if digits(0..4) && b.get(4) == Some(&b'-') && digits(5..7) && b.get(7) == Some(&b'-') && digits(8..10)
        && (b.len() == 10 || !b[10].is_ascii_digit()) {
            return NaiveDate::from_ymd_opt(num(0..4)? as i32, num(5..7)?, num(8..10)?);
        }
    if digits(0..2) && b.get(2) == Some(&b'.') && digits(3..5) && b.get(5) == Some(&b'.') {
        if b.len() == 10 && digits(6..10) {
            return NaiveDate::from_ymd_opt(num(6..10)? as i32, num(3..5)?, num(0..2)?);
        }
        if b.len() == 8 && digits(6..8) {
            return NaiveDate::from_ymd_opt(2000 + num(6..8)? as i32, num(3..5)?, num(0..2)?);
        }
    }
    None
}

/// Folder named exactly `DD.MM.YYYY` (meeting day folders).
pub fn is_day_folder(name: &str) -> bool {
    name.len() == 10 && date_in_name(name).is_some() && name.as_bytes()[2] == b'.'
}

/// Date of a vault-relative note path: from the file stem, else from a `DD.MM.YYYY` parent folder.
pub fn note_date(rel: &str) -> Option<NaiveDate> {
    let mut parts = rel.rsplit('/');
    let file = parts.next()?;
    let stem = file.strip_suffix(".md").unwrap_or(file);
    date_in_name(stem).or_else(|| parts.next().filter(|p| is_day_folder(p)).and_then(date_in_name))
}

/// Last path segment.
pub fn leaf(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Parent of a vault-relative path ("" = root).
pub fn parent(rel: &str) -> &str {
    rel.rfind('/').map_or("", |i| &rel[..i])
}

pub fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        let d = |y, m, dd| NaiveDate::from_ymd_opt(y, m, dd);
        assert_eq!(date_in_name("2026-11-12 — Обзор"), d(2026, 11, 12));
        assert_eq!(date_in_name("2026-11-12-10-30"), d(2026, 11, 12));
        assert_eq!(date_in_name("12.11.2026"), d(2026, 11, 12));
        assert_eq!(date_in_name("12.11.26"), d(2026, 11, 12));
        assert_eq!(date_in_name("20261112"), None);
        assert_eq!(date_in_name("Обзор"), None);
        assert_eq!(note_date("Work/W/Meetings/11.12.2026/Daily Sync.md"), d(2026, 12, 11));
        assert!(is_day_folder("01.09.2026"));
        assert!(!is_day_folder("Meetings"));
    }

    #[test]
    fn rng_is_stable() {
        let mut a = Rng::seeded("x");
        let mut b = Rng::seeded("x");
        assert_eq!(a.next_u64(), b.next_u64());
        assert_eq!(fnv1a(b"sage"), fnv1a(b"sage"));
    }
}

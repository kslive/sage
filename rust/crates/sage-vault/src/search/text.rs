//! Tokenising and ru/en stemming shared by the index and query side.

use std::sync::LazyLock;

use rust_stemmers::{Algorithm, Stemmer};

/// Longest token kept (longer runs are cut; they are never useful search terms).
pub const MAX_TOKEN_CHARS: usize = 64;

static RUSSIAN: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::Russian));
static ENGLISH: LazyLock<Stemmer> = LazyLock::new(|| Stemmer::create(Algorithm::English));

/// A word of the source text: its byte range and the lowercased form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub start: usize,
    pub end: usize,
    pub lower: String,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
}

/// Lowercase + `ё` → `е` (Russian texts use both spellings interchangeably).
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        for l in c.to_lowercase() {
            out.push(if l == 'ё' { 'е' } else { l });
        }
    }
    out
}

/// Splits `text` into alphanumeric words (Unicode-aware), lowercased and `ё`-folded.
pub fn words(text: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in text.char_indices() {
        if is_word_char(c) {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            push_word(&mut out, text, s, i);
        }
    }
    if let Some(s) = start {
        push_word(&mut out, text, s, text.len());
    }
    out
}

fn push_word(out: &mut Vec<Word>, text: &str, s: usize, e: usize) {
    let raw = &text[s..e];
    let raw = match raw.char_indices().nth(MAX_TOKEN_CHARS) {
        Some((cut, _)) => &raw[..cut],
        None => raw,
    };
    out.push(Word { start: s, end: s + raw.len(), lower: fold(raw) });
}

/// Stem of one lowercased word: Russian Snowball for Cyrillic words, English Snowball for Latin
/// words, unchanged otherwise (numbers, mixed scripts, other alphabets).
pub fn stem(lower: &str) -> String {
    let cyr = lower.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let lat = lower.chars().any(|c| c.is_ascii_alphabetic());
    if cyr && !lat {
        RUSSIAN.stem(lower).into_owned()
    } else if lat && !cyr && lower.chars().all(|c| c.is_ascii_alphanumeric()) {
        ENGLISH.stem(lower).into_owned()
    } else {
        lower.to_string()
    }
}

/// Stems of every word of `text`, in order.
pub fn stems(text: &str) -> Vec<String> {
    words(text).into_iter().map(|w| stem(&w.lower)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn russian_and_english_stems_meet() {
        assert_eq!(stem(&fold("встречи")), stem(&fold("встреча")));
        assert_eq!(stem(&fold("Встречу")), stem("встреча"));
        assert_eq!(stem("meetings"), stem("meeting"));
        assert_eq!(stem(&fold("ёлка")), stem("елка"));
        assert_eq!(stem("2026"), "2026");
    }

    #[test]
    fn words_keep_byte_ranges() {
        let t = "План: встречи, meeting-notes 2026!";
        let w = words(t);
        let got: Vec<&str> = w.iter().map(|w| &t[w.start..w.end]).collect();
        assert_eq!(got, ["План", "встречи", "meeting", "notes", "2026"]);
        assert_eq!(w[0].lower, "план");
    }
}

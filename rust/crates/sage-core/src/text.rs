//! Swift/Foundation string semantics the ports rely on: `CharacterSet` whitespace classes, trimming,
//! `removingPercentEncoding`, and `localizedCaseInsensitiveCompare` (Foundation itself, for exact order).

use std::cmp::Ordering;

use objc2_foundation::{NSComparisonResult, NSString};

/// `CharacterSet.whitespaces`: Unicode General Category Zs plus U+0009 (no newlines).
pub fn is_swift_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

/// `CharacterSet.whitespacesAndNewlines` (= Unicode White_Space, which is `char::is_whitespace`).
pub fn is_swift_whitespace_or_newline(c: char) -> bool {
    c.is_whitespace()
}

/// `trimmingCharacters(in: .whitespaces)`.
pub fn trim_ws(s: &str) -> &str {
    s.trim_matches(is_swift_whitespace)
}

/// `trimmingCharacters(in: .whitespacesAndNewlines)`.
pub fn trim_ws_nl(s: &str) -> &str {
    s.trim_matches(char::is_whitespace)
}

/// `removingPercentEncoding`: `None` when a `%` is not followed by two hex digits or the decoded
/// bytes are not UTF-8 (Foundation returns nil in both cases).
pub fn removing_percent_encoding(s: &str) -> Option<String> {
    if !s.contains('%') {
        return Some(s.to_owned());
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |b: u8| (b as char).to_digit(16);
            let hi = bytes.get(i + 1).copied().and_then(hex)?;
            let lo = bytes.get(i + 2).copied().and_then(hex)?;
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Swift `localizedCaseInsensitiveCompare` (Foundation, current locale) — the sidebar/tree order.
pub fn localized_case_insensitive_compare(a: &str, b: &str) -> Ordering {
    let (na, nb) = (NSString::from_str(a), NSString::from_str(b));
    match na.localizedCaseInsensitiveCompare(&nb) {
        NSComparisonResult::Ascending => Ordering::Less,
        NSComparisonResult::Descending => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

/// `a.localizedCaseInsensitiveCompare(b) == .orderedSame`.
pub fn localized_case_insensitive_eq(a: &str, b: &str) -> bool {
    localized_case_insensitive_compare(a, b) == Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_classes() {
        assert!(
            is_swift_whitespace(' ') && is_swift_whitespace('\t') && is_swift_whitespace('\u{A0}')
        );
        assert!(!is_swift_whitespace('\n') && !is_swift_whitespace('\r'));
        assert_eq!(trim_ws("  a\r "), "a\r");
        assert_eq!(trim_ws_nl("\n a \r\n"), "a");
    }

    #[test]
    fn percent_decoding() {
        assert_eq!(removing_percent_encoding("A%20B").as_deref(), Some("A B"));
        assert_eq!(removing_percent_encoding("%D1%8F").as_deref(), Some("я"));
        assert_eq!(removing_percent_encoding("100%"), None);
        assert_eq!(removing_percent_encoding("%zz"), None);
        assert_eq!(removing_percent_encoding("%FF"), None);
        assert_eq!(removing_percent_encoding("plain").as_deref(), Some("plain"));
    }

    #[test]
    fn localized_compare_is_case_insensitive() {
        assert_eq!(
            localized_case_insensitive_compare("alpha", "Beta"),
            Ordering::Less
        );
        assert_eq!(
            localized_case_insensitive_compare("Заметка", "заметка"),
            Ordering::Equal
        );
        assert_eq!(
            localized_case_insensitive_compare("zebra", "Alpha"),
            Ordering::Greater
        );
        assert!(localized_case_insensitive_eq("README", "readme"));
    }
}

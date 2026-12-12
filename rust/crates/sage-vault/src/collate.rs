//! Foundation `localizedCaseInsensitiveCompare` with the keys built once per entry (tree builds only).
//!
//! `localizedCaseInsensitiveCompare:` is documented as `compare:options:NSCaseInsensitiveSearch
//! range:locale:[NSLocale currentLocale]`; calling that form with one cached locale and NSStrings
//! created once per name keeps a 10k-node tree build inside its budget (no per-comparison bridging).
//! One-shot comparisons elsewhere use `sage_core::text::localized_case_insensitive_compare`.

use std::cmp::Ordering;

use objc2::rc::Retained;
use objc2_foundation::{NSComparisonResult, NSLocale, NSRange, NSString, NSStringCompareOptions};

pub(crate) struct Collator {
    locale: Retained<NSLocale>,
}

impl Collator {
    pub(crate) fn new() -> Collator {
        Collator { locale: NSLocale::currentLocale() }
    }

    pub(crate) fn key(&self, s: &str) -> Retained<NSString> {
        NSString::from_str(s)
    }

    pub(crate) fn compare(&self, a: &NSString, b: &NSString) -> Ordering {
        let range = NSRange::new(0, a.length());
        // SAFETY: `locale` is an NSLocale, the type the method expects; range covers the receiver.
        let r = unsafe {
            a.compare_options_range_locale(b, NSStringCompareOptions::CaseInsensitiveSearch, range, Some(&self.locale))
        };
        match r {
            NSComparisonResult::Ascending => Ordering::Less,
            NSComparisonResult::Descending => Ordering::Greater,
            _ => Ordering::Equal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_sage_core_localized_case_insensitive_compare() {
        let names = [
            "apple.md", "Banana.md", "Zeta", "alpha", "ёжик", "Ежевика", "Встреча", "встреча", "Note 10.md",
            "Note 2.md", "a b.md", "a.md", "Work", "work", "Ä", "a", "2026-12-01.md", "_inbox", "Émile",
        ];
        objc2::rc::autoreleasepool(|_| {
            let c = Collator::new();
            for a in names {
                for b in names {
                    assert_eq!(
                        c.compare(&c.key(a), &c.key(b)),
                        sage_core::text::localized_case_insensitive_compare(a, b),
                        "{a} vs {b}"
                    );
                }
            }
        });
    }
}

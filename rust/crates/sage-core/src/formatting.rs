//! Formatting helpers (`Formatting.swift` + its `String`/`URL` extensions). Sizes and relative times go
//! through Foundation formatters so the text matches 1.1.0 exactly (locale-dependent separators).

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::foundation;
use crate::localization::AppLanguage;
use crate::text::{removing_percent_encoding, trim_ws_nl};

/// `ByteCountFormatter` file style limited to MB/GB, as 1.1.0, but in the **app UI language**
/// (the system formatter takes its units from the process localization and its separators from the
/// system locale, so a ru UI on an en Mac would read «37 MB»): «4,7 ГБ» / «4.7 GB», «37 МБ».
/// Decimal units; MB with ≤ 1 decimal, GB with ≤ 2, rounded half up, trailing zeros dropped; a value
/// that rounds to 1000 MB moves to GB — the exact rules measured off `ByteCountFormatter` (macOS 26).
/// Zero reads «0 МБ» (the system's «Zero KB» is the only deliberate difference).
pub fn file_size(bytes: i64, lang: AppLanguage) -> String {
    let bytes = bytes.max(0) as u64;
    let tenths_mb = (bytes + 50_000) / 100_000;
    let (scaled, decimals, unit) = if tenths_mb < 10_000 {
        (tenths_mb, 1, if lang == AppLanguage::Ru { "МБ" } else { "MB" })
    } else {
        ((bytes + 5_000_000) / 10_000_000, 2, if lang == AppLanguage::Ru { "ГБ" } else { "GB" })
    };
    let pow = 10u64.pow(decimals);
    let (int, mut frac, mut digits) = (scaled / pow, scaled % pow, decimals);
    while digits > 0 && frac % 10 == 0 {
        frac /= 10;
        digits -= 1;
    }
    let (group, point) = if lang == AppLanguage::Ru { ('\u{a0}', ',') } else { (',', '.') };
    let mut s = String::new();
    let int_s = int.to_string();
    for (i, c) in int_s.chars().enumerate() {
        if i > 0 && (int_s.len() - i) % 3 == 0 {
            s.push(group);
        }
        s.push(c);
    }
    if digits > 0 {
        s.push(point);
        s.push_str(&format!("{frac:0width$}", width = digits as usize));
    }
    s.push(' ');
    s.push_str(unit);
    s
}

/// Download speed «5.0 <unit>» (`unit` = localized «МБ/с» / «MB/s»); ≥ 10 MB/s without decimals.
pub fn speed(bytes_per_sec: f64, unit: &str) -> String {
    let mbps = bytes_per_sec / (1024.0 * 1024.0);
    let value = if mbps >= 10.0 {
        format!("{mbps:.0}")
    } else {
        format!("{mbps:.1}")
    };
    format!("{value} {unit}")
}

/// «2,9 ГБ / 4,7 ГБ» (`progress(done:total:)`) in the app UI language.
pub fn progress(done: i64, total: i64, lang: AppLanguage) -> String {
    format!("{} / {}", file_size(done, lang), file_size(total, lang))
}

/// `RelativeDateTimeFormatter` (short units) in the UI language: «5 мин. назад» / «5 min. ago».
pub fn relative_time(date: SystemTime, now: SystemTime, lang: AppLanguage) -> String {
    foundation::relative_time(date, now, lang.locale_identifier())
}

/// [`relative_time`], but «только что» (`just_now`) within 60 s either way (the formatter says
/// «через 0 сек.» at ≈0).
pub fn relative_or_just_now(
    date: SystemTime,
    now: SystemTime,
    just_now: &str,
    lang: AppLanguage,
) -> String {
    if abs_diff(now, date) < Duration::from_secs(60) {
        return just_now.to_owned();
    }
    relative_time(date, now, lang)
}

fn abs_diff(a: SystemTime, b: SystemTime) -> Duration {
    a.duration_since(b).unwrap_or_else(|e| e.duration())
}

/// Background update check due: `last` absent or at least `interval` ago (`shouldCheck`).
pub fn should_check(last: Option<SystemTime>, now: SystemTime, interval: Duration) -> bool {
    match last {
        None => true,
        Some(last) => {
            now.duration_since(last).is_ok_and(|d| d >= interval)
                || (interval.is_zero() && last >= now)
        }
    }
}

/// Recording timer «m:ss» (6 → «0:06», 75 → «1:15»); negative → «0:00».
pub fn elapsed_clock(seconds: i64) -> String {
    let s = seconds.max(0);
    format!("{}:{:02}", s / 60, s % 60)
}

/// Typed prefix + recognized text: empty transcript → prefix; empty prefix → transcript; else joined
/// by one space (`mergeVoiceText`; partial and final both merge from the same prefix).
pub fn merge_voice_text(prefix: &str, transcript: &str) -> String {
    let t = trim_ws_nl(transcript);
    if t.is_empty() {
        return prefix.to_owned();
    }
    if prefix.is_empty() {
        t.to_owned()
    } else {
        format!("{prefix} {t}")
    }
}

/// System-prompt date line (`dateContext`): today + weekday + yesterday, ISO dates, in `tz` (`None` = system).
pub fn date_context(now: SystemTime, tz: Option<&str>) -> String {
    let iso = |t| foundation::format_date(t, "yyyy-MM-dd", "en_US_POSIX", tz);
    let weekday = foundation::format_date(now, "EEEE", "en_US", tz);
    let yesterday = foundation::add_days(now, -1, tz);
    format!(
        "Today is {} ({weekday}). Yesterday was {}. Note files are often named by date YYYY-MM-DD; use search_notes with the date to find notes for a given day.",
        iso(now),
        iso(yesterday)
    )
}

/// Commit message «Sage · <action> · 2026-06-24 17:30» (numeric en_US_POSIX date, system time zone
/// unless `tz` is given).
pub fn git_commit_message(action: &str, date: SystemTime, tz: Option<&str>) -> String {
    format!(
        "Sage · {action} · {}",
        foundation::format_date(date, "yyyy-MM-dd HH:mm", "en_US_POSIX", tz)
    )
}

/// Name without a trailing `.md` (`withoutMDExtension`, case-sensitive like 1.1.0).
pub fn without_md_extension(s: &str) -> &str {
    s.strip_suffix(".md").unwrap_or(s)
}

/// Link target as clicked in chat/editor: percent-decode (kept raw when invalid), then trim `<`, `>`
/// and spaces (`normalizedLinkTarget`; order matters — CommonMark `<…>` wraps paths with spaces).
pub fn normalized_link_target(s: &str) -> String {
    let decoded = removing_percent_encoding(s).unwrap_or_else(|| s.to_owned());
    decoded
        .trim_matches(|c| c == '<' || c == '>' || c == ' ')
        .to_owned()
}

/// Case-insensitive search key: trim spaces/tabs + lowercase (`normalizedSearchKey`).
pub fn normalized_search_key(s: &str) -> String {
    crate::text::trim_ws(s).to_lowercase()
}

/// Words split on spaces and newlines (`wordCount`).
pub fn word_count(s: &str) -> usize {
    s.split(|c: char| c == ' ' || is_newline(c))
        .filter(|w| !w.is_empty())
        .count()
}

/// Swift `Character.isNewline`.
fn is_newline(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{0B}' | '\u{0C}' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

/// `standardizedFileURL.pathComponents` of an absolute path ("/" first; `.`/`..` resolved lexically).
fn components(p: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in p.components() {
        match c {
            Component::RootDir => out.push("/".to_owned()),
            Component::CurDir | Component::Prefix(_) => {}
            Component::ParentDir => {
                if out.len() > 1 {
                    out.pop();
                }
            }
            Component::Normal(s) => out.push(s.to_string_lossy().into_owned()),
        }
    }
    out
}

/// Path relative to the vault root (AI citations, history rows); outside the root → last component
/// (`URL.relativePath(from:)`).
pub fn relative_path(path: &Path, root: &Path) -> String {
    let (root_c, self_c) = (components(root), components(path));
    if self_c.len() >= root_c.len() && self_c[..root_c.len()] == root_c[..] {
        return self_c[root_c.len()..].join("/");
    }
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Breadcrumb segments of a note relative to the vault, leaf without `.md`
/// (`/V/Reference/python-shpargalka.md` from `/V` → `["Reference", "python-shpargalka"]`); outside the
/// root or without one → `[leaf without extension]` (`URL.crumbSegments(from:)`).
pub fn crumb_segments(path: &Path, root: Option<&Path>) -> Vec<String> {
    let stem = || {
        vec![
            path.file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ]
    };
    let Some(root) = root else { return stem() };
    let rel = relative_path(path, root);
    let mut parts: Vec<String> = rel
        .split('/')
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let Some(last) = parts.last_mut() else {
        return stem();
    };
    *last = without_md_extension(last).to_owned();
    parts
}

/// Joins a vault-relative link target onto a base directory like `URL(fileURLWithPath:relativeTo:)
/// .standardizedFileURL` (absolute targets stay absolute; `.`/`..` resolved lexically).
pub fn join_standardized(base: &Path, target: &str) -> PathBuf {
    let joined = if target.starts_with('/') {
        PathBuf::from(target)
    } else {
        base.join(target)
    };
    let mut out = PathBuf::from("/");
    for c in components(&joined).into_iter().skip(1) {
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    // DomainTests.swift — FormattingTests
    #[test]
    fn test_speed() {
        assert_eq!(speed(0.0, "МБ/с"), "0.0 МБ/с");
        assert_eq!(speed(0.0, "MB/s"), "0.0 MB/s");
        assert!(speed(5.0 * 1024.0 * 1024.0, "MB/s").contains("5.0"));
        assert!(speed(20.0 * 1024.0 * 1024.0, "MB/s").contains("20"));
    }

    #[test]
    fn test_progress_composes_sizes() {
        assert_eq!(progress(1_000_000, 5_000_000, AppLanguage::En), "1 MB / 5 MB");
    }

    #[test]
    fn test_relative_time_injected_now() {
        assert!(!relative_time(at(10_000 - 3600), at(10_000), AppLanguage::En).is_empty());
        assert!(!relative_time(at(10_000 - 3600), at(10_000), AppLanguage::Ru).is_empty());
    }

    #[test]
    fn test_note_word_count() {
        assert_eq!(word_count("one two\nthree  four"), 4);
    }

    // RedesignFoundationTests.swift
    #[test]
    fn test_date_context_has_today_and_yesterday() {
        let now = at(1_750_000_000); // 2025-06-15 15:06:40 UTC
        let line = date_context(now, Some("UTC"));
        assert!(line.contains("2025-06-15"), "{line}");
        assert!(line.contains("2025-06-14"), "{line}");
        assert!(line.contains("(Sunday)"), "{line}");
    }

    #[test]
    fn test_crumb_segments() {
        let root = Path::new("/V");
        assert_eq!(
            crumb_segments(Path::new("/V/Reference/python-shpargalka.md"), Some(root)),
            ["Reference", "python-shpargalka"]
        );
        assert_eq!(
            crumb_segments(Path::new("/V/note.md"), Some(root)),
            ["note"]
        );
        assert_eq!(crumb_segments(Path::new("/Other/x.md"), Some(root)), ["x"]);
        assert_eq!(crumb_segments(Path::new("/V/a/b.md"), None), ["b"]);
    }

    #[test]
    fn test_relative_or_just_now() {
        let now = SystemTime::now();
        assert_eq!(
            relative_or_just_now(now, now, "только что", AppLanguage::Ru),
            "только что"
        );
        assert_eq!(
            relative_or_just_now(now - Duration::from_secs(5), now, "now", AppLanguage::En),
            "now"
        );
        assert_ne!(
            relative_or_just_now(now - Duration::from_secs(3600), now, "now", AppLanguage::En),
            "now"
        );
    }

    #[test]
    fn test_should_check() {
        let now = SystemTime::now();
        let hour = Duration::from_secs(3600);
        assert!(should_check(None, now, hour));
        assert!(!should_check(
            Some(now - Duration::from_secs(60)),
            now,
            hour
        ));
        assert!(should_check(
            Some(now - Duration::from_secs(7200)),
            now,
            hour
        ));
    }

    #[test]
    fn test_app_version_non_empty() {
        assert!(!crate::APP_VERSION.is_empty());
        assert_eq!(crate::APP_VERSION, "2.0.0");
    }

    #[test]
    fn test_elapsed_clock() {
        for (s, want) in [
            (0, "0:00"),
            (6, "0:06"),
            (59, "0:59"),
            (60, "1:00"),
            (75, "1:15"),
            (605, "10:05"),
            (-3, "0:00"),
        ] {
            assert_eq!(elapsed_clock(s), want);
        }
    }

    #[test]
    fn test_git_commit_message() {
        // 2026-06-24 17:30 UTC
        let date = at(1_782_322_200);
        assert_eq!(
            git_commit_message("auto-sync", date, Some("UTC")),
            "Sage · auto-sync · 2026-06-24 17:30"
        );
        assert!(git_commit_message("автосинхронизация", date, None).contains("автосинхронизация"));
    }

    #[test]
    fn test_string_normalizers() {
        assert_eq!(normalized_link_target("Helpers/A%20B.md"), "Helpers/A B.md");
        assert_eq!(normalized_link_target("<Helpers/A B.md>"), "Helpers/A B.md");
        assert_eq!(normalized_link_target("  note.md  "), "note.md");
        assert_eq!(normalized_link_target("plain.md"), "plain.md");
        assert_eq!(normalized_link_target("100%.md"), "100%.md");
        assert_eq!(normalized_search_key("  Hello World  "), "hello world");
        assert_eq!(normalized_search_key("ЗАМЕТКА"), "заметка");
    }

    #[test]
    fn test_merge_voice_text() {
        assert_eq!(merge_voice_text("", "привет"), "привет");
        assert_eq!(merge_voice_text("заметка", "привет"), "заметка привет");
        assert_eq!(merge_voice_text("заметка", "  привет  "), "заметка привет");
        assert_eq!(merge_voice_text("x", "   "), "x");
        assert_eq!(merge_voice_text("заметка", "прив"), "заметка прив");
        assert_eq!(merge_voice_text("заметка", "привет"), "заметка привет");
    }

    #[test]
    fn relative_path_rules() {
        assert_eq!(
            relative_path(Path::new("/V/a/b.md"), Path::new("/V")),
            "a/b.md"
        );
        assert_eq!(
            relative_path(Path::new("/V/a/../c.md"), Path::new("/V/")),
            "c.md"
        );
        assert_eq!(relative_path(Path::new("/W/x.md"), Path::new("/V")), "x.md");
        assert_eq!(
            join_standardized(Path::new("/V/dir"), "../a b.md"),
            PathBuf::from("/V/a b.md")
        );
        assert_eq!(
            join_standardized(Path::new("/V"), "/abs/n.md"),
            PathBuf::from("/abs/n.md")
        );
    }

    #[test]
    fn file_size_follows_app_language() {
        use AppLanguage::{En, Ru};
        // (bytes, en, ru) — en values are `ByteCountFormatter` output ([.useMB, .useGB], .file).
        let cases: [(i64, &str, &str); 16] = [
            (1, "0 MB", "0 МБ"),
            (400_000, "0.4 MB", "0,4 МБ"),
            (1_049_999, "1 MB", "1 МБ"),
            (1_050_000, "1.1 MB", "1,1 МБ"),
            (23_100_000, "23.1 MB", "23,1 МБ"),
            (37_000_000, "37 MB", "37 МБ"),
            (37_450_000, "37.5 MB", "37,5 МБ"),
            (99_950_000, "100 MB", "100 МБ"),
            (999_949_999, "999.9 MB", "999,9 МБ"),
            (999_950_000, "1 GB", "1 ГБ"),
            (1_004_999_999, "1 GB", "1 ГБ"),
            (1_005_000_000, "1.01 GB", "1,01 ГБ"),
            (1_750_000_000, "1.75 GB", "1,75 ГБ"),
            (4_700_000_000, "4.7 GB", "4,7 ГБ"),
            (12_345_678_901, "12.35 GB", "12,35 ГБ"),
            (1_500_000_000_000, "1,500 GB", "1\u{a0}500 ГБ"),
        ];
        for (b, en, ru) in cases {
            assert_eq!(file_size(b, En), en, "{b}");
            assert_eq!(file_size(b, Ru), ru, "{b}");
        }
        assert_eq!(file_size(-5, Ru), "0 МБ");
        assert_eq!(progress(12_300_000, 37_000_000, Ru), "12,3 МБ / 37 МБ");
    }
}

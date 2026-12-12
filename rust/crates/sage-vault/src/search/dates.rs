//! Dates in note names/frontmatter and natural-language date ranges (ru/en) for `find_by_date`.

use chrono::{DateTime, Datelike, Days, FixedOffset, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use super::text::fold;

/// Inclusive calendar-day range, interpreted in `offset` (mtime → local day).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DateRange {
    pub from: NaiveDate,
    pub to: NaiveDate,
    /// UTC offset in seconds used to turn file mtimes into calendar days.
    pub offset_secs: i32,
}

impl DateRange {
    pub fn new(from: NaiveDate, to: NaiveDate, offset: FixedOffset) -> DateRange {
        let (from, to) = if from <= to { (from, to) } else { (to, from) };
        DateRange { from, to, offset_secs: offset.local_minus_utc() }
    }

    pub fn day(d: NaiveDate, offset: FixedOffset) -> DateRange {
        DateRange::new(d, d, offset)
    }

    pub fn offset(&self) -> FixedOffset {
        FixedOffset::east_opt(self.offset_secs).unwrap_or(FixedOffset::east_opt(0).expect("utc"))
    }

    pub fn contains(&self, d: NaiveDate) -> bool {
        self.from <= d && d <= self.to
    }

    /// Human label, e.g. `2026-12-11` or `2026-11-01 … 2026-11-30`.
    pub fn label(&self) -> String {
        if self.from == self.to { self.from.to_string() } else { format!("{} … {}", self.from, self.to) }
    }

    /// Parses a date or a relative expression against `now` (its offset is used for mtimes):
    /// `2026-12-11`, `11.12.2026`, `11.12`, `2026-11`, `2026`, `today`/`сегодня`, `yesterday`/`вчера`,
    /// `позавчера`, `this/last week`, `на этой/прошлой неделе`, `this/last month`, `в этом/прошлом месяце`,
    /// month names (`ноябрь`, `за ноябрь`, `в ноябре 2025`, `November`), `N days ago`, `N дней назад`,
    /// `last N days`, `за последние N дней`, `this/last year`. A month without a year means the most
    /// recent such month that is not in the future.
    pub fn parse(expr: &str, now: DateTime<FixedOffset>) -> Option<DateRange> {
        let off = *now.offset();
        let today = now.date_naive();
        let e = fold(expr.trim());
        let e = e.trim_matches(|c: char| c.is_whitespace() || c == '.' || c == '?' || c == '!' || c == ',');
        if e.is_empty() {
            return None;
        }
        // Exact dates first.
        if let Some(d) = parse_full_date(e) {
            return Some(DateRange::day(d, off));
        }
        let words: Vec<&str> = e.split_whitespace().filter(|w| !FILLER.contains(w)).collect();
        let joined = words.join(" ");
        let j = joined.as_str();
        let day = |d: NaiveDate| Some(DateRange::day(d, off));
        match j {
            "today" | "сегодня" | "сегодняшние" | "сегодняшний" => return day(today),
            "yesterday" | "вчера" | "вчерашние" | "вчерашний" => return day(today - Days::new(1)),
            "day before yesterday" | "позавчера" => return day(today - Days::new(2)),
            "tomorrow" | "завтра" => return day(today + Days::new(1)),
            _ => {}
        }
        let week_start = today - Days::new(today.weekday().num_days_from_monday() as u64);
        let month_start = today.with_day(1)?;
        match j {
            "this week" | "эта неделя" | "этой неделе" | "эту неделю" | "неделя" | "неделю" => {
                return Some(DateRange::new(week_start, week_start + Days::new(6), off));
            }
            "last week" | "previous week" | "прошлая неделя" | "прошлой неделе" | "прошлую неделю" => {
                let s = week_start - Days::new(7);
                return Some(DateRange::new(s, s + Days::new(6), off));
            }
            "this month" | "этот месяц" | "этом месяце" | "месяц" => return Some(month_range(month_start, off)),
            "last month" | "previous month" | "прошлый месяц" | "прошлом месяце" => {
                return Some(month_range(month_start - Months::new(1), off));
            }
            "this year" | "этот год" | "этом году" => {
                return Some(DateRange::new(NaiveDate::from_ymd_opt(today.year(), 1, 1)?, NaiveDate::from_ymd_opt(today.year(), 12, 31)?, off));
            }
            "last year" | "прошлый год" | "прошлом году" => {
                let y = today.year() - 1;
                return Some(DateRange::new(NaiveDate::from_ymd_opt(y, 1, 1)?, NaiveDate::from_ymd_opt(y, 12, 31)?, off));
            }
            _ => {}
        }
        // "N days ago" / "N дней назад" / "last N days" / "последние N дней".
        let nums: Vec<u64> = words.iter().filter_map(|w| w.parse::<u64>().ok()).collect();
        let has = |set: &[&str]| words.iter().any(|w| set.iter().any(|s| w.starts_with(s)));
        if nums.len() == 1 && has(&["day", "дн", "день", "дня"]) {
            let n = nums[0].min(3650);
            if has(&["ago", "назад"]) {
                return day(today - Days::new(n));
            }
            if has(&["last", "past", "последн", "прошедш"]) {
                return Some(DateRange::new(today - Days::new(n.saturating_sub(1)), today, off));
            }
        }
        // Month name with optional year.
        if let Some(m) = words.iter().find_map(|w| month_of(w)) {
            let year = words.iter().filter_map(|w| w.parse::<i32>().ok()).find(|y| (1900..=2200).contains(y));
            let y = match year {
                Some(y) => y,
                None if m > today.month() => today.year() - 1,
                None => today.year(),
            };
            return Some(month_range(NaiveDate::from_ymd_opt(y, m, 1)?, off));
        }
        // Year-month / year / day.month.
        if let Some((y, m)) = parse_year_month(j) {
            return Some(month_range(NaiveDate::from_ymd_opt(y, m, 1)?, off));
        }
        if j.len() == 4
            && let Ok(y) = j.parse::<i32>()
                && (1900..=2200).contains(&y) {
                    return Some(DateRange::new(NaiveDate::from_ymd_opt(y, 1, 1)?, NaiveDate::from_ymd_opt(y, 12, 31)?, off));
                }
        if let Some((d, m)) = parse_day_month(j) {
            let mut date = NaiveDate::from_ymd_opt(today.year(), m, d)?;
            if date > today {
                date = NaiveDate::from_ymd_opt(today.year() - 1, m, d)?;
            }
            return day(date);
        }
        None
    }
}

const FILLER: &[&str] = &["за", "в", "во", "на", "с", "от", "of", "in", "on", "for", "during", "the", "from", "notes", "заметки", "встречи"];

fn month_range(first: NaiveDate, off: FixedOffset) -> DateRange {
    let last = first + Months::new(1) - Days::new(1);
    DateRange::new(first, last, off)
}

/// Month number for a ru (any case, incl. short forms) or en month word.
fn month_of(w: &str) -> Option<u32> {
    const RU: [&str; 12] = ["янв", "фев", "мар", "апр", "ма", "июн", "июл", "авг", "сен", "окт", "ноя", "дек"];
    const EN: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    const EN_FULL: [&str; 12] =
        ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    if let Some(i) = EN_FULL.iter().position(|m| *m == w) {
        return Some(i as u32 + 1);
    }
    if (w.len() == 3 || (w.len() == 4 && w.ends_with('.')))
        && let Some(i) = EN.iter().position(|m| w.starts_with(m)) {
            return Some(i as u32 + 1);
        }
    // Russian: "май/мая/мае" need an exact check (the "ма" prefix would also match "март").
    if matches!(w, "май" | "мая" | "мае") {
        return Some(5);
    }
    if w.starts_with("мар") {
        return Some(3);
    }
    for (i, p) in RU.iter().enumerate() {
        if i == 4 {
            continue;
        }
        if w.starts_with(p) && w.chars().count() >= 3 && w.chars().all(|c| ('а'..='я').contains(&c) || c == '.') {
            return Some(i as u32 + 1);
        }
    }
    None
}

fn parse_year_month(s: &str) -> Option<(i32, u32)> {
    let b = s.as_bytes();
    if b.len() == 7 && (b[4] == b'-' || b[4] == b'.' || b[4] == b'/') {
        let y = s[..4].parse().ok()?;
        let m = s[5..].parse().ok()?;
        if (1..=12).contains(&m) {
            return Some((y, m));
        }
    }
    // MM.YYYY
    if b.len() == 7 && (b[2] == b'.' || b[2] == b'/' || b[2] == b'-') {
        let m = s[..2].parse().ok()?;
        let y = s[3..].parse().ok()?;
        if (1..=12).contains(&m) {
            return Some((y, m));
        }
    }
    None
}

fn parse_day_month(s: &str) -> Option<(u32, u32)> {
    let (d, m) = s.split_once(['.', '/'])?;
    if d.is_empty() || m.is_empty() || d.len() > 2 || m.len() > 2 {
        return None;
    }
    let d: u32 = d.parse().ok()?;
    let m: u32 = m.parse().ok()?;
    ((1..=31).contains(&d) && (1..=12).contains(&m)).then_some((d, m))
}

fn parse_full_date(s: &str) -> Option<NaiveDate> {
    let s = s.trim();
    let digits_sep = s.chars().all(|c| c.is_ascii_digit() || matches!(c, '-' | '.' | '/' | '_'));
    if !digits_sep {
        return None;
    }
    let d = date_in_text(s)?;
    // The whole expression must be the date.
    (s.len() == 10 || s.len() == 8).then_some(d)
}

/// The first calendar date written in `s`: `YYYY-MM-DD`, `YYYY.MM.DD`, `YYYY_MM_DD`, `YYYY/MM/DD`,
/// `DD.MM.YYYY`, `DD-MM-YYYY`, `DD/MM/YYYY`, or `YYYYMMDD` (8 digits standing alone). Digits must not
/// continue on either side.
pub fn date_in_text(s: &str) -> Option<NaiveDate> {
    let b = s.as_bytes();
    let digit = |i: usize| i < b.len() && b[i].is_ascii_digit();
    let num = |i: usize, n: usize| -> Option<u32> {
        if i + n > b.len() || !(i..i + n).all(digit) {
            return None;
        }
        s[i..i + n].parse().ok()
    };
    let sep = |i: usize| i < b.len() && matches!(b[i], b'-' | b'.' | b'_' | b'/');
    let mut i = 0;
    while i < b.len() {
        if digit(i) && (i == 0 || !digit(i - 1)) {
            // YYYY-MM-DD
            if let (Some(y), true, Some(m), true, Some(d)) = (num(i, 4), sep(i + 4), num(i + 5, 2), sep(i + 7), num(i + 8, 2))
                && b[i + 4] == b[i + 7] && !digit(i + 10)
                    && let Some(date) = NaiveDate::from_ymd_opt(y as i32, m, d) {
                        return Some(date);
                    }
            // DD.MM.YYYY
            if let (Some(d), true, Some(m), true, Some(y)) = (num(i, 2), sep(i + 2), num(i + 3, 2), sep(i + 5), num(i + 6, 4))
                && b[i + 2] == b[i + 5] && !digit(i + 10)
                    && let Some(date) = NaiveDate::from_ymd_opt(y as i32, m, d) {
                        return Some(date);
                    }
            // YYYYMMDD
            if let (Some(y), Some(m), Some(d)) = (num(i, 4), num(i + 4, 2), num(i + 6, 2))
                && !digit(i + 8) && (1900..=2200).contains(&y)
                    && let Some(date) = NaiveDate::from_ymd_opt(y as i32, m, d) {
                        return Some(date);
                    }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<FixedOffset> {
        DateTime::parse_from_rfc3339("2026-12-12T10:00:00+03:00").unwrap()
    }
    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }
    fn range(e: &str) -> (NaiveDate, NaiveDate) {
        let r = DateRange::parse(e, now()).unwrap_or_else(|| panic!("{e}"));
        (r.from, r.to)
    }

    #[test]
    fn dates_in_names() {
        assert_eq!(date_in_text("2026-12-11 — планёрка"), Some(d(2026, 12, 11)));
        assert_eq!(date_in_text("2026-12-11-10-30"), Some(d(2026, 12, 11)));
        assert_eq!(date_in_text("11.12.2026"), Some(d(2026, 12, 11)));
        assert_eq!(date_in_text("notes_2026_01_05"), Some(d(2026, 1, 5)));
        assert_eq!(date_in_text("20261211 standup"), Some(d(2026, 12, 11)));
        assert_eq!(date_in_text("v1.2.3"), None);
        assert_eq!(date_in_text("2026-13-01"), None);
        assert_eq!(date_in_text("12026-12-11"), None);
    }

    #[test]
    fn relative_expressions() {
        assert_eq!(range("вчера"), (d(2026, 12, 11), d(2026, 12, 11)));
        assert_eq!(range("Yesterday"), (d(2026, 12, 11), d(2026, 12, 11)));
        assert_eq!(range("сегодня"), (d(2026, 12, 12), d(2026, 12, 12)));
        assert_eq!(range("позавчера"), (d(2026, 12, 10), d(2026, 12, 10)));
        assert_eq!(range("за ноябрь"), (d(2026, 11, 1), d(2026, 11, 30)));
        assert_eq!(range("в ноябре 2025"), (d(2025, 11, 1), d(2025, 11, 30)));
        assert_eq!(range("November"), (d(2026, 11, 1), d(2026, 11, 30)));
        assert_eq!(range("за май"), (d(2026, 5, 1), d(2026, 5, 31)));
        assert_eq!(range("март"), (d(2026, 3, 1), d(2026, 3, 31)));
        assert_eq!(range("на прошлой неделе"), (d(2026, 11, 30), d(2026, 12, 6)));
        assert_eq!(range("this week"), (d(2026, 12, 7), d(2026, 12, 13)));
        assert_eq!(range("в прошлом месяце"), (d(2026, 11, 1), d(2026, 11, 30)));
        assert_eq!(range("3 дня назад"), (d(2026, 12, 9), d(2026, 12, 9)));
        assert_eq!(range("last 7 days"), (d(2026, 12, 6), d(2026, 12, 12)));
        assert_eq!(range("за последние 7 дней"), (d(2026, 12, 6), d(2026, 12, 12)));
        assert_eq!(range("2026-11"), (d(2026, 11, 1), d(2026, 11, 30)));
        assert_eq!(range("2025"), (d(2025, 1, 1), d(2025, 12, 31)));
        assert_eq!(range("2026-12-11"), (d(2026, 12, 11), d(2026, 12, 11)));
        assert_eq!(range("11.12.2026"), (d(2026, 12, 11), d(2026, 12, 11)));
        assert_eq!(range("11.12"), (d(2026, 12, 11), d(2026, 12, 11)));
        assert_eq!(range("25.12"), (d(2025, 12, 25), d(2025, 12, 25)));
        assert!(DateRange::parse("когда-нибудь", now()).is_none());
        assert_eq!(DateRange::parse("вчера", now()).unwrap().offset_secs, 3 * 3600);
    }
}

//! Small safe wrappers over the Foundation classes whose output Sage 1.1.0 showed verbatim
//! (formatters, calendars, bookmarks). Each object is created per call: these run on workers or
//! in rare UI updates, never in hot loops.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::{
    NSCalendar, NSCalendarIdentifierGregorian, NSCalendarOptions, NSCalendarUnit, NSData, NSDate,
    NSDateFormatter, NSLocale, NSRelativeDateTimeFormatter, NSRelativeDateTimeFormatterUnitsStyle,
    NSString, NSTimeZone, NSURL, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions,
};

pub(crate) fn unix(t: SystemTime) -> f64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    }
}

pub(crate) fn from_unix(secs: f64) -> SystemTime {
    if secs >= 0.0 {
        UNIX_EPOCH + Duration::from_secs_f64(secs)
    } else {
        UNIX_EPOCH - Duration::from_secs_f64(-secs)
    }
}

fn ns_date(t: SystemTime) -> Retained<NSDate> {
    NSDate::dateWithTimeIntervalSince1970(unix(t))
}

fn time_zone(tz: Option<&str>) -> Retained<NSTimeZone> {
    tz.and_then(|name| NSTimeZone::timeZoneWithName(&NSString::from_str(name)))
        .unwrap_or_else(NSTimeZone::systemTimeZone)
}

/// `Calendar.current` (tz `None`) or a Gregorian calendar in the named time zone.
fn calendar(tz: Option<&str>) -> Retained<NSCalendar> {
    match tz {
        None => NSCalendar::currentCalendar(),
        Some(_) => {
            // SAFETY: NSCalendarIdentifierGregorian is an immutable framework constant.
            let cal = NSCalendar::calendarWithIdentifier(unsafe { NSCalendarIdentifierGregorian })
                .expect("Gregorian calendar");
            cal.setTimeZone(&time_zone(tz));
            cal
        }
    }
}

/// `RelativeDateTimeFormatter` (`unitsStyle = .short`, given locale) `localizedString(for:relativeTo:)`.
pub(crate) fn relative_time(date: SystemTime, now: SystemTime, locale: &str) -> String {
    let f = NSRelativeDateTimeFormatter::new();
    f.setLocale(Some(&NSLocale::localeWithLocaleIdentifier(
        &NSString::from_str(locale),
    )));
    f.setUnitsStyle(NSRelativeDateTimeFormatterUnitsStyle::Short);
    f.localizedStringForDate_relativeToDate(&ns_date(date), &ns_date(now))
        .to_string()
}

/// `DateFormatter` with a fixed `dateFormat`, locale identifier and time zone (`None` = system).
pub(crate) fn format_date(t: SystemTime, pattern: &str, locale: &str, tz: Option<&str>) -> String {
    let f = NSDateFormatter::new();
    f.setLocale(Some(&NSLocale::localeWithLocaleIdentifier(
        &NSString::from_str(locale),
    )));
    f.setCalendar(Some(&calendar(tz)));
    f.setTimeZone(Some(&time_zone(tz)));
    f.setDateFormat(Some(&NSString::from_str(pattern)));
    f.stringFromDate(&ns_date(t)).to_string()
}

/// `calendar.isDate(a, inSameDayAs: b)`.
pub(crate) fn same_day(a: SystemTime, b: SystemTime, tz: Option<&str>) -> bool {
    calendar(tz).isDate_inSameDayAsDate(&ns_date(a), &ns_date(b))
}

/// `calendar.date(byAdding: .day, value: days, to: t) ?? t`.
pub(crate) fn add_days(t: SystemTime, days: isize, tz: Option<&str>) -> SystemTime {
    calendar(tz)
        .dateByAddingUnit_value_toDate_options(
            NSCalendarUnit::Day,
            days,
            &ns_date(t),
            NSCalendarOptions::empty(),
        )
        .map(|d| from_unix(d.timeIntervalSince1970()))
        .unwrap_or(t)
}

/// `Locale.preferredLanguages`.
pub(crate) fn preferred_languages() -> Vec<String> {
    NSLocale::preferredLanguages()
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// `url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)` (plain,
/// not security-scoped — SettingsStore.swift:113-116).
pub(crate) fn bookmark(path: &Path) -> Option<Vec<u8>> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
        NSURLBookmarkCreationOptions::empty(),
        None,
        None,
    )
    .ok()
    .map(|d| d.to_vec())
}

/// `URL(resolvingBookmarkData:relativeTo: nil, bookmarkDataIsStale:)` → path (stale bookmarks still resolve).
pub(crate) fn resolve_bookmark(data: &[u8]) -> Option<PathBuf> {
    let data = NSData::with_bytes(data);
    let mut stale = Bool::NO;
    // SAFETY: `stale` is a valid, writable BOOL for the duration of the call.
    let url = unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &data,
            NSURLBookmarkResolutionOptions::empty(),
            None,
            &mut stale,
        )
    }
    .ok()?;
    url.path().map(|p| PathBuf::from(p.to_string()))
}

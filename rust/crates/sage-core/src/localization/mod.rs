//! UI strings, en + ru (Localization module of 1.1.0; Chinese dropped in 2.0). The tables are generated
//! by `gen/localization.py` from the 1.1.0 Swift `Strings{EN,RU}.swift` plus `gen/strings.2_0.json`
//! (2.0 additions; drafts flagged until the owner approves them). Runtime-switchable like
//! `LocaleManager`: [`set_language`] changes what [`t`] returns; persistence is [`crate::settings`].

#[rustfmt::skip]
mod generated;

use std::sync::atomic::{AtomicU8, Ordering};

pub use generated::Key;
use generated::{COUNT, DRAFT, EN, NAMES, RU};

use crate::git::GitSyncOutcome;

/// Interface language (`AppLanguage.swift`; the Chinese case is gone — stored values map to English).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AppLanguage {
    Ru,
    En,
}

impl AppLanguage {
    /// Segment order of 1.1.0 (`CaseIterable`: ru, en).
    pub const ALL: [AppLanguage; 2] = [AppLanguage::Ru, AppLanguage::En];

    /// Stored value (`rawValue`) for `sage.language`.
    pub fn raw(self) -> &'static str {
        match self {
            AppLanguage::Ru => "ru",
            AppLanguage::En => "en",
        }
    }

    /// `AppLanguage(rawValue:)` for the two kept languages (any other stored value → `None`).
    pub fn from_raw(raw: &str) -> Option<AppLanguage> {
        match raw {
            "ru" => Some(AppLanguage::Ru),
            "en" => Some(AppLanguage::En),
            _ => None,
        }
    }

    /// `AppLanguage.fromSystem(Locale.preferredLanguages)`: the first preferred code we support
    /// (`ru*` → ru, `en*` → en); Chinese codes now fall through like any unsupported language; else English.
    pub fn from_system(codes: &[impl AsRef<str>]) -> AppLanguage {
        for code in codes {
            let lower = code.as_ref().to_lowercase();
            if lower.starts_with("ru") {
                return AppLanguage::Ru;
            }
            if lower.starts_with("en") {
                return AppLanguage::En;
            }
        }
        AppLanguage::En
    }

    /// [`AppLanguage::from_system`] over `Locale.preferredLanguages`.
    pub fn system() -> AppLanguage {
        AppLanguage::from_system(&crate::foundation::preferred_languages())
    }

    /// Locale identifier (`localeIdentifier`).
    pub fn locale_identifier(self) -> &'static str {
        self.raw()
    }

    /// Short segment label (`menuLabel`).
    pub fn menu_label(self) -> &'static str {
        match self {
            AppLanguage::Ru => "Рус",
            AppLanguage::En => "EN",
        }
    }

    /// Name in the language itself (`nativeName`).
    pub fn native_name(self) -> &'static str {
        match self {
            AppLanguage::Ru => "Русский",
            AppLanguage::En => "English",
        }
    }

    /// English name (AI system prompts, `englishName`).
    pub fn english_name(self) -> &'static str {
        match self {
            AppLanguage::Ru => "Russian",
            AppLanguage::En => "English",
        }
    }

    /// `flag`.
    pub fn flag(self) -> &'static str {
        match self {
            AppLanguage::Ru => "🇷🇺",
            AppLanguage::En => "🇬🇧",
        }
    }

    /// «N файлов» for a folder context (`filesCount`): Russian three-form agreement, English file/files.
    pub fn files_count(self, n: i64) -> String {
        let word = match self {
            AppLanguage::Ru => ["файл", "файла", "файлов"][plural_form(self, n)],
            AppLanguage::En => ["file", "files"][plural_form(self, n)],
        };
        format!("{n} {word}")
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(1); // En until the app sets the resolved language

fn encode(l: AppLanguage) -> u8 {
    match l {
        AppLanguage::Ru => 0,
        AppLanguage::En => 1,
    }
}

/// Current interface language (process-wide).
pub fn language() -> AppLanguage {
    if CURRENT.load(Ordering::Relaxed) == 0 {
        AppLanguage::Ru
    } else {
        AppLanguage::En
    }
}

/// Switches the interface language for [`t`] (does not persist; see `Settings::set_language`).
pub fn set_language(l: AppLanguage) {
    CURRENT.store(encode(l), Ordering::Relaxed);
}

/// String of `key` in the current language.
pub fn t(key: Key) -> &'static str {
    tr(language(), key)
}

/// String of `key` in `lang`.
pub fn tr(lang: AppLanguage, key: Key) -> &'static str {
    match lang {
        AppLanguage::Ru => RU[key as usize],
        AppLanguage::En => EN[key as usize],
    }
}

impl Key {
    /// Dotted Swift path (`settings.languageSub`).
    pub fn name(self) -> &'static str {
        NAMES[self as usize]
    }

    /// `true` while the copy is a 2.0 draft awaiting the owner's approval.
    pub fn is_draft(self) -> bool {
        DRAFT[self as usize]
    }

    /// Key by dotted Swift path.
    pub fn from_name(name: &str) -> Option<Key> {
        NAMES.iter().position(|n| *n == name).map(|i| Key::ALL[i])
    }
}

/// Number of keys (both tables have exactly this many entries).
pub const KEY_COUNT: usize = COUNT;

/// Replaces `{name}` placeholders: `fill(t(Key::EngineKeyMissing), &[("name", "GLM")])`.
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (name, value) in args {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

/// Plural form index: Russian one/few/many (1, 21 → one; 2–4, 22–24 → few; 0, 5–20, 11–14 → many),
/// English one/other.
pub fn plural_form(lang: AppLanguage, n: i64) -> usize {
    let (a, b) = (n.abs() % 100, n.abs() % 10);
    match lang {
        AppLanguage::En => usize::from(n != 1),
        AppLanguage::Ru if (11..=14).contains(&a) => 2,
        AppLanguage::Ru if b == 1 => 0,
        AppLanguage::Ru if (2..=4).contains(&b) => 1,
        AppLanguage::Ru => 2,
    }
}

/// Plural string (`one|other` / `one|few|many` forms) for `n` in `lang`, `{n}` filled.
/// A key without forms is used as-is.
pub fn plural_in(lang: AppLanguage, key: Key, n: i64) -> String {
    let forms: Vec<&str> = tr(lang, key).split('|').collect();
    let form = forms[plural_form(lang, n).min(forms.len() - 1)];
    fill(form, &[("n", &n.to_string())])
}

/// [`plural_in`] in the current language.
pub fn plural(key: Key, n: i64) -> String {
    plural_in(language(), key, n)
}

/// Localized toast for a sync result (`gitSyncToast`): semantic codes → text in `lang`; a raw git
/// stderr in `Failed` is shown as-is (empty → the localized generic error).
pub fn git_sync_toast(outcome: &GitSyncOutcome, lang: AppLanguage) -> (&'static str, String, bool) {
    let s = |k| tr(lang, k);
    match outcome {
        GitSyncOutcome::Synced { pushed } => {
            ("✓", format!("{} · {pushed}", s(Key::GitSyncPushed)), false)
        }
        GitSyncOutcome::UpToDate => ("✓", s(Key::GitSyncUpToDate).to_owned(), false),
        GitSyncOutcome::Conflict { file } => {
            ("⚠️", format!("{} · {file}", s(Key::GitSyncConflict)), true)
        }
        GitSyncOutcome::NoRepo => ("⚠️", s(Key::GitSyncNoRepo).to_owned(), true),
        GitSyncOutcome::UnrelatedHistories => ("⚠️", s(Key::GitSyncUnrelated).to_owned(), true),
        GitSyncOutcome::Failed { reason } if reason.trim().is_empty() => {
            ("⚠️", s(Key::GitSyncFailed).to_owned(), true)
        }
        GitSyncOutcome::Failed { reason } => ("⚠️", reason.clone(), true),
    }
}

#[cfg(test)]
mod tests {
    //! Port of `Localization/Tests/LocalizationParityTests.swift` (3 tests, en/ru only) plus the
    //! `AppLanguage` tests of `CoreKit/Tests/{DomainTests,RedesignFoundationTests}.swift`.
    use super::*;

    #[test]
    fn tables_have_one_entry_per_key() {
        assert_eq!(Key::ALL.len(), KEY_COUNT);
        assert_eq!(NAMES.len(), KEY_COUNT);
        for (i, k) in Key::ALL.iter().enumerate() {
            assert_eq!(*k as usize, i);
            assert_eq!(Key::from_name(k.name()), Some(*k));
        }
    }

    #[test]
    fn test_all_fields_non_empty() {
        const { assert!(KEY_COUNT > 50, "suspiciously few keys") };
        for lang in AppLanguage::ALL {
            for k in Key::ALL {
                assert!(
                    !tr(lang, k).trim().is_empty(),
                    "{lang:?}.{} empty",
                    k.name()
                );
            }
        }
    }

    #[test]
    fn test_same_field_set_across_languages_and_no_chinese() {
        // One table entry per key in each language by construction; check no CJK and plural/placeholder shape.
        let cjk = |s: &str| {
            s.chars().any(|c| matches!(c, '\u{2E80}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF00}'..='\u{FFEF}'))
        };
        for k in Key::ALL {
            let (en, ru) = (tr(AppLanguage::En, k), tr(AppLanguage::Ru, k));
            assert!(!cjk(en) && !cjk(ru), "{}", k.name());
            if en.contains('|') || ru.contains('|') {
                assert_eq!(
                    (en.split('|').count(), ru.split('|').count()),
                    (2, 3),
                    "{}",
                    k.name()
                );
            }
        }
        assert_eq!(
            tr(AppLanguage::En, Key::SettingsLanguageSub),
            "Русский or English"
        );
    }

    #[test]
    fn test_git_sync_toast_localizes() {
        let en = git_sync_toast(&GitSyncOutcome::UpToDate, AppLanguage::En);
        assert_eq!(en.1, "Up to date");
        assert!(!en.2);
        assert_eq!(
            git_sync_toast(&GitSyncOutcome::UpToDate, AppLanguage::Ru).1,
            "Актуально"
        );
        assert!(
            git_sync_toast(&GitSyncOutcome::Synced { pushed: 3 }, AppLanguage::Ru)
                .1
                .contains('3')
        );
        assert!(
            git_sync_toast(&GitSyncOutcome::Synced { pushed: 3 }, AppLanguage::En)
                .1
                .starts_with("Pushed")
        );
        assert!(git_sync_toast(&GitSyncOutcome::UnrelatedHistories, AppLanguage::Ru).2);
        assert_eq!(
            git_sync_toast(
                &GitSyncOutcome::Failed {
                    reason: "fatal: boom".into()
                },
                AppLanguage::En
            )
            .1,
            "fatal: boom"
        );
        assert_eq!(
            git_sync_toast(
                &GitSyncOutcome::Failed {
                    reason: String::new()
                },
                AppLanguage::Ru
            )
            .1,
            "Ошибка git"
        );
        assert!(
            git_sync_toast(
                &GitSyncOutcome::Conflict {
                    file: "n.md".into()
                },
                AppLanguage::En
            )
            .1
            .contains("n.md")
        );
    }

    #[test]
    fn test_files_count_plural() {
        let ru = AppLanguage::Ru;
        for (n, want) in [
            (1, "1 файл"),
            (2, "2 файла"),
            (4, "4 файла"),
            (5, "5 файлов"),
            (9, "9 файлов"),
            (11, "11 файлов"),
            (21, "21 файл"),
            (24, "24 файла"),
            (0, "0 файлов"),
        ] {
            assert_eq!(ru.files_count(n), want);
        }
        assert_eq!(AppLanguage::En.files_count(1), "1 file");
        assert_eq!(AppLanguage::En.files_count(3), "3 files");
    }

    #[test]
    fn test_app_language_from_system() {
        assert_eq!(AppLanguage::from_system(&["ru-RU"]), AppLanguage::Ru);
        assert_eq!(AppLanguage::from_system(&["en-US"]), AppLanguage::En);
        assert_eq!(
            AppLanguage::from_system(&["fr-FR", "de-DE"]),
            AppLanguage::En
        );
        assert_eq!(AppLanguage::from_system(&[] as &[&str]), AppLanguage::En);
        assert_eq!(
            AppLanguage::from_system(&["fr-FR", "ru-RU"]),
            AppLanguage::Ru
        );
    }

    #[test]
    fn test_app_language_mappings() {
        assert!(!AppLanguage::Ru.flag().is_empty());
        assert_eq!(AppLanguage::ALL.len(), 2);
        assert!(!AppLanguage::En.native_name().is_empty());
        for l in AppLanguage::ALL {
            assert_eq!(AppLanguage::from_raw(l.raw()), Some(l));
        }
    }

    #[test]
    fn plural_and_fill() {
        assert_eq!(
            plural_in(AppLanguage::Ru, Key::ChatStepReadMany, 1),
            "Прочитал 1 заметку"
        );
        assert_eq!(
            plural_in(AppLanguage::Ru, Key::ChatStepReadMany, 3),
            "Прочитал 3 заметки"
        );
        assert_eq!(
            plural_in(AppLanguage::Ru, Key::ChatStepReadMany, 12),
            "Прочитал 12 заметок"
        );
        assert_eq!(
            plural_in(AppLanguage::En, Key::ChatStepReadMany, 1),
            "Read 1 note"
        );
        assert_eq!(
            plural_in(AppLanguage::En, Key::ChatStepReadMany, 2),
            "Read 2 notes"
        );
        assert_eq!(
            fill(
                tr(AppLanguage::En, Key::EngineKeyMissing),
                &[("name", "GLM")]
            ),
            "GLM: key needed"
        );
    }

    #[test]
    fn switching_language() {
        set_language(AppLanguage::Ru);
        assert_eq!(t(Key::CommonCancel), "Отмена");
        set_language(AppLanguage::En);
        assert_eq!(t(Key::CommonCancel), "Cancel");
    }
}

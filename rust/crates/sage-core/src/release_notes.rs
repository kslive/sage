//! What's New text from a GitHub release body (`ReleaseNotes.swift`): Sage notes are multilingual
//! (`## 🇬🇧 English`, `## 🇷🇺 Русский`, and — in 1.x bodies — a Chinese section) with a shared footer
//! after the last `---` (SHA-256) and install instructions inside each section. The user only needs
//! the "what's new" part of their language. The Chinese markers stay only so a Chinese heading still
//! ends the preceding section when parsing old bodies.

use crate::localization::AppLanguage;
use crate::text::{trim_ws, trim_ws_nl};

fn markers(language: AppLanguage) -> [&'static str; 2] {
    match language {
        AppLanguage::En => ["🇬🇧", "English"],
        AppLanguage::Ru => ["🇷🇺", "Русск"],
    }
}

/// Section headings of every language 1.x notes ever had.
const ALL_MARKERS: [&str; 6] = ["🇬🇧", "English", "🇷🇺", "Русск", "🇨🇳", "中文"];

/// Lines starting the service tail of a section (update/install instructions; not needed once updated).
const TAIL_MARKERS: [&str; 9] = [
    "**Обновление с",
    "**Updating from",
    "**从",
    "**Чистая установка",
    "**Fresh install",
    "**全新安装",
    "**Требования",
    "**Requires",
    "**系统要求",
];

/// The section of `language`, footer stripped; the whole stripped body when no language sections exist.
pub fn localized_section(body: &str, language: AppLanguage) -> String {
    let stripped = strip_footer(body);
    let wanted = markers(language);
    let mut collected: Vec<&str> = Vec::new();
    let mut in_section = false;
    for line in stripped.split('\n') {
        let is_heading = line.starts_with("## ");
        if is_heading && wanted.iter().any(|m| line.contains(m)) {
            in_section = true;
            continue;
        }
        if is_heading && ALL_MARKERS.iter().any(|m| line.contains(m)) {
            if in_section {
                break;
            }
            continue;
        }
        if in_section {
            collected.push(line);
        }
    }
    let joined = collected.join("\n");
    let section = trim_ws_nl(&joined);
    if section.is_empty() {
        stripped
    } else {
        section.to_owned()
    }
}

/// Text for the What's New card: the localized section without the install tail (and the `---` before it).
pub fn announcement(body: &str, language: AppLanguage) -> String {
    let section = localized_section(body, language);
    let lines: Vec<&str> = section.split('\n').collect();
    if let Some(cut) = lines.iter().position(|l| {
        let t = trim_ws(l);
        TAIL_MARKERS.iter().any(|m| t.starts_with(m))
    }) {
        let head = lines[..cut].join("\n");
        let head = trim_ws_nl(&head);
        let cleaned = head.strip_suffix("---").unwrap_or(head);
        let result = trim_ws_nl(cleaned);
        if !result.is_empty() {
            return result.to_owned();
        }
    }
    section
}

/// Drops everything from the LAST line that is `---` (trimmed of spaces/tabs).
pub fn strip_footer(body: &str) -> String {
    let lines: Vec<&str> = body.split('\n').collect();
    if let Some(cut) = lines.iter().rposition(|l| trim_ws(l) == "---") {
        return trim_ws_nl(&lines[..cut].join("\n")).to_owned();
    }
    trim_ws_nl(body).to_owned()
}

#[cfg(test)]
mod tests {
    //! Port of `CoreKit/Tests/ReleaseNotesTests.swift` (4 tests). The 1.0.2 body below is the real
    //! trilingual shape; the Chinese section must not leak into en/ru.
    use super::*;

    const BODY: &str = "**Sage 1.0.2** — hotfix.

🇬🇧 English · 🇷🇺 Русский · 🇨🇳 中文

---

## 🇬🇧 English

**Fixed** — data loss.
- bullet one

**Updating from 1.0.0 / 1.0.1**
Open Settings.

**Requires:** macOS 15+.

---

## 🇷🇺 Русский

**Исправлено** — потеря текста.
- пункт один

**Обновление с 1.0.0 / 1.0.1**
Откройте Настройки.

---

## 🇨🇳 中文

**修复** —— 文本丢失。

**从 1.0.0 / 1.0.1 更新**
打开设置。

---

**SHA-256** `Sage-1.0.2.zip`:
```
deadbeef
```";

    #[test]
    fn test_localized_section_per_language() {
        let ru = localized_section(BODY, AppLanguage::Ru);
        assert!(ru.contains("Исправлено"));
        assert!(!ru.contains("Fixed"));
        assert!(!ru.contains("修复"));
        assert!(!ru.contains("SHA-256"), "footer stripped");
        let en = localized_section(BODY, AppLanguage::En);
        assert!(en.contains("Fixed"));
        assert!(!en.contains("Исправлено"));
        assert!(!en.contains("修复"));
    }

    #[test]
    fn test_announcement_cuts_install_tail() {
        let ru = announcement(BODY, AppLanguage::Ru);
        assert!(ru.contains("Исправлено") && ru.contains("пункт один"));
        assert!(!ru.contains("Обновление с") && !ru.contains("Настройки."));
        let en = announcement(BODY, AppLanguage::En);
        assert!(en.contains("bullet one"));
        assert!(!en.contains("Updating from") && !en.contains("Requires"));
    }

    #[test]
    fn test_fallback_when_no_language_sections() {
        let plain = "Simple notes body.\n\n---\n\nSHA footer";
        assert_eq!(
            localized_section(plain, AppLanguage::Ru),
            "Simple notes body."
        );
        assert_eq!(announcement(plain, AppLanguage::En), "Simple notes body.");
    }

    #[test]
    fn test_strip_footer_without_separator() {
        assert_eq!(strip_footer("  just text  "), "just text");
    }
}

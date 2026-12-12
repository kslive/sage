//! Structural shape of a vault (folder tree + note file names), anonymised.
//!
//! `extract` reads **directory entry names only** (never file contents, sizes or times) from a vault and produces a
//! committed manifest (`shape/owner-shape.json`) from which `replica` generates the synthetic fixture vault.
//! Anonymisation keeps everything structural and drops everything personal:
//! - folder names at depth ≤ 3 and every `DD.MM.YYYY` day folder are kept verbatim (the agent's pain points are
//!   `Work/U/Meetings` vs `Work/W/Meetings`); deeper non-date folders (people under `1x1`) get fictional names;
//! - note names keep dates, digits, punctuation, emoji and word count; every letter run is replaced by a synthetic
//!   word of the same script (Cyrillic/Latin), consistently (same original word → same synthetic word), so recurring
//!   meeting names stay duplicated across sibling day folders; NFD-composed names stay NFD.
//! - non-`.md` files are kept only as a count per extension.

use crate::util::{fnv1a, is_day_folder, join};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Shape {
    pub version: u32,
    /// Totals of the source tree (non-hidden, `assets` skipped — 1.1.0 tree rules).
    pub source: SourceStats,
    /// Every folder (root = ""), sorted by path, with its direct note file names (`*.md`), sorted.
    pub folders: Vec<FolderShape>,
    /// Non-markdown files: extension → count (names dropped).
    pub other_files: BTreeMap<String, u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SourceStats {
    pub notes: u32,
    /// Including the root, like `find -type d` on the vault.
    pub folders: u32,
    /// Folders per depth (depth 1 = top level).
    pub folders_by_depth: BTreeMap<u32, u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FolderShape {
    pub path: String,
    pub notes: Vec<String>,
}

impl Shape {
    pub fn load(path: &Path) -> io::Result<Shape> {
        let text = fs::read_to_string(path)?;
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("shape serialises");
        s.push('\n');
        s
    }

    pub fn note_paths(&self) -> impl Iterator<Item = String> + '_ {
        self.folders.iter().flat_map(|f| f.notes.iter().map(move |n| join(&f.path, n)))
    }

    /// Recomputes `source` from `folders` (used to check a generated replica against the manifest).
    pub fn stats_of(folders: &[FolderShape]) -> SourceStats {
        let mut by_depth = BTreeMap::new();
        for f in folders.iter().filter(|f| !f.path.is_empty()) {
            *by_depth.entry(f.path.split('/').count() as u32).or_insert(0) += 1;
        }
        SourceStats {
            notes: folders.iter().map(|f| f.notes.len() as u32).sum(),
            folders: folders.len() as u32,
            folders_by_depth: by_depth,
        }
    }
}

/// 1.1.0 tree rules (`VaultService.swift:10-47`): skip hidden entries and dirs named `assets`; only `*.md` notes.
fn skip_dir(name: &str) -> bool {
    name.starts_with('.') || name == "assets"
}

fn is_note(name: &str) -> bool {
    !name.starts_with('.') && crate::oracle::is_md(name)
}

/// Raw (non-anonymised) structure; stays in memory only.
struct RawTree {
    folders: Vec<(String, Vec<String>)>,
    other: BTreeMap<String, u32>,
}

fn walk(root: &Path) -> io::Result<RawTree> {
    let mut out = RawTree { folders: Vec::new(), other: BTreeMap::new() };
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let dir = if rel.is_empty() { root.to_path_buf() } else { root.join(&rel) };
        let mut notes = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let ft = entry.file_type()?;
            if ft.is_dir() {
                if !skip_dir(&name) {
                    stack.push(join(&rel, &name));
                }
            } else if is_note(&name) {
                notes.push(name);
            } else if !name.starts_with('.') {
                let ext = Path::new(&name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                *out.other.entry(ext).or_insert(0) += 1;
            }
        }
        out.folders.push((rel, notes));
    }
    Ok(out)
}

/// Non-anonymised folder/note names of a **synthetic** vault (count/shape checks on generated replicas only).
pub fn extract_raw_names(vault: &Path) -> io::Result<Vec<FolderShape>> {
    let raw = walk(vault)?;
    let mut v: Vec<FolderShape> = raw
        .folders
        .into_iter()
        .map(|(path, mut notes)| {
            notes.sort();
            FolderShape { path, notes }
        })
        .collect();
    v.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(v)
}

/// Reads names only and returns the anonymised shape.
pub fn extract(vault: &Path) -> io::Result<Shape> {
    let raw = walk(vault)?;
    Ok(anonymise(raw))
}

fn anonymise(raw: RawTree) -> Shape {
    // Fictional people for deep non-date folders, assigned in sorted order of the originals (stable, collision-free).
    let mut deep: BTreeSet<String> = BTreeSet::new();
    for (path, _) in &raw.folders {
        for (i, seg) in path.split('/').enumerate() {
            if i >= 3 && !is_day_folder(seg) {
                deep.insert(seg.nfc().collect());
            }
        }
    }
    let folder_map: HashMap<String, String> = deep
        .into_iter()
        .enumerate()
        .map(|(i, orig)| {
            let base = PEOPLE[i % PEOPLE.len()];
            let name = if i < PEOPLE.len() { base.to_string() } else { format!("{base} {}", i / PEOPLE.len() + 1) };
            (orig, name)
        })
        .collect();

    let mut words = WordMap::default();
    let mut folders: Vec<FolderShape> = raw
        .folders
        .into_iter()
        .map(|(path, notes)| {
            let anon_path = path
                .split('/')
                .enumerate()
                .map(|(i, seg)| {
                    if path.is_empty() || i < 3 || is_day_folder(seg) {
                        seg.to_string()
                    } else {
                        let key: String = seg.nfc().collect();
                        folder_map[&key].clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("/");
            let mut taken = BTreeSet::new();
            let mut anon_notes: Vec<String> = notes
                .iter()
                .map(|n| {
                    let stem = &n[..n.len() - 3];
                    let mut s = words.name(stem);
                    let mut k = 2;
                    while !taken.insert(s.to_lowercase()) {
                        s = format!("{} {k}", words.name(stem));
                        k += 1;
                    }
                    format!("{s}.md")
                })
                .collect();
            anon_notes.sort();
            FolderShape { path: anon_path, notes: anon_notes }
        })
        .collect();
    folders.sort_by(|a, b| a.path.cmp(&b.path));
    let source = Shape::stats_of(&folders);
    Shape { version: 1, source, folders, other_files: raw.other }
}

#[derive(Default)]
struct WordMap {
    map: HashMap<String, String>,
}

impl WordMap {
    /// Replaces every letter run of `stem` by a synthetic word of the same script; keeps all other characters.
    fn name(&mut self, stem: &str) -> String {
        let nfd_source = stem.chars().any(|c| c == '\u{0306}' || c == '\u{0308}');
        let composed: String = stem.nfc().collect();
        let mut out = String::new();
        let mut run = String::new();
        for c in composed.chars().chain(std::iter::once('\0')) {
            if c.is_alphabetic() {
                run.push(c);
                continue;
            }
            if !run.is_empty() {
                out.push_str(&self.word(&run));
                run.clear();
            }
            if c != '\0' {
                out.push(c);
            }
        }
        if nfd_source { out.nfd().collect() } else { out }
    }

    fn word(&mut self, orig: &str) -> String {
        // Tiny structural tokens ("x" in "1x1", "U", "W", "#") carry no personal data and keep names recognisable.
        if orig.chars().count() <= 1 {
            return orig.to_string();
        }
        let key = orig.to_lowercase();
        let base = self
            .map
            .entry(key.clone())
            .or_insert_with(|| {
                let cyr = orig.chars().filter(|c| ('\u{0400}'..='\u{04FF}').contains(c)).count() * 2 >= orig.chars().count();
                let list = if cyr { RU_WORDS } else { EN_WORDS };
                list[(fnv1a(key.as_bytes()) % list.len() as u64) as usize].to_string()
            })
            .clone();
        let upper = orig.chars().next().is_some_and(char::is_uppercase);
        let all_upper = orig.chars().all(|c| !c.is_lowercase());
        if all_upper {
            base.to_uppercase()
        } else if upper {
            let mut cs = base.chars();
            cs.next().map(|f| f.to_uppercase().chain(cs).collect()).unwrap_or_default()
        } else {
            base
        }
    }
}

/// Fictional people (1x1 folders, participants, wikilinks).
pub const PEOPLE: &[&str] = &[
    "Иван Соколов", "Мария Лебедева", "Пётр Волков", "Анна Морозова", "Олег Никитин", "Елена Орлова", "Глеб Зайцев",
    "Ирина Белова", "Тимур Каримов", "Наталья Кузьмина", "Роман Фёдоров", "Ксения Егорова",
];

/// Synthetic vocabulary for note names (Cyrillic). Contains «й» words so NFD names occur naturally.
pub const RU_WORDS: &[&str] = &[
    "обзор", "синк", "планирование", "релиз", "бюджет", "команда", "ретро", "демо", "встреча", "дизайн", "задачи",
    "найм", "итоги", "стратегия", "платформа", "архитектура", "метрики", "квартал", "продукт", "клиенты", "отчёт",
    "запуск", "проект", "миграция", "интеграция", "поддержка", "качество", "сервис", "данные", "аналитика",
    "безопасность", "инфраструктура", "мобильный", "веб", "партнёры", "контракт", "онбординг", "обучение",
    "заметки", "идеи", "черновик", "план", "разбор", "статус", "приоритеты", "дорожная", "карта", "новый", "общий",
    "еженедельный", "утренний", "большой", "малый", "срочный", "второй", "третий", "этап", "фаза", "модуль", "поиск",
    "профиль", "оплата", "доставка", "уведомления", "календарь", "чат", "отзывы", "рост", "воронка", "лидеры",
    "стандарты", "процессы", "сделка", "совет", "комитет", "согласование", "оценка", "грейды", "ревью", "лонгрид",
];

/// Synthetic vocabulary for note names (Latin).
pub const EN_WORDS: &[&str] = &[
    "review", "sync", "planning", "release", "budget", "team", "retro", "demo", "meeting", "design", "tasks", "hiring",
    "summary", "strategy", "platform", "architecture", "metrics", "quarter", "product", "clients", "report", "launch",
    "project", "migration", "integration", "support", "quality", "service", "data", "analytics", "security", "infra",
    "mobile", "web", "partners", "contract", "onboarding", "training", "notes", "ideas", "draft", "plan", "status",
    "priorities", "roadmap", "weekly", "daily", "standup", "kickoff", "growth", "funnel", "leads", "process", "deal",
    "board", "approval", "estimate", "grades", "backend", "frontend", "api", "gateway", "vector", "summit", "harbor",
    "delta", "core", "edge", "pilot", "beta", "alpha", "stream", "guide", "setup", "checklist", "runbook",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymises_names_and_keeps_structure() {
        let raw = RawTree {
            folders: vec![
                (String::new(), vec![]),
                ("Work".into(), vec![]),
                ("Work/W".into(), vec!["План встреч.md".into()]),
                ("Work/W/1x1".into(), vec![]),
                ("Work/W/1x1/Секретный Человек".into(), vec!["1x1- Секретный Человек 2.md".into()]),
                ("Work/W/Meetings".into(), vec!["2026-11-12 — Тайная встреча.md".into(), "2026-11-12-10-30.md".into()]),
                ("Work/W/Meetings/11.12.2026".into(), vec!["Weekly Secret Sync.md".into()]),
                ("Work/W/Meetings/10.12.2026".into(), vec!["Weekly Secret Sync.md".into()]),
            ],
            other: BTreeMap::new(),
        };
        let shape = anonymise(raw);
        let all = serde_json::to_string(&shape).unwrap();
        assert!(!all.contains("Секрет") && !all.contains("Тайн") && !all.contains("Secret"));
        assert!(shape.folders.iter().any(|f| f.path == "Work/W/Meetings/11.12.2026"));
        assert!(shape.folders.iter().any(|f| f.path == "Work/W/1x1/Иван Соколов"));
        let w = shape.folders.iter().find(|f| f.path == "Work/W/Meetings").unwrap();
        assert!(w.notes.contains(&"2026-11-12-10-30.md".to_string()));
        let a = &shape.folders.iter().find(|f| f.path.ends_with("11.12.2026")).unwrap().notes;
        let b = &shape.folders.iter().find(|f| f.path.ends_with("10.12.2026")).unwrap().notes;
        assert_eq!(a, b, "recurring names stay duplicated across sibling folders");
        assert_eq!(shape.source.notes, 6);
        assert_eq!(shape.source.folders, 8);
    }

    #[test]
    fn nfd_names_stay_nfd() {
        let mut w = WordMap::default();
        let nfd: String = "Мои\u{0306} отчёт".nfd().collect();
        let out = w.name(&nfd);
        assert_eq!(out, out.nfd().collect::<String>());
    }
}

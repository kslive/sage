//! Ground truth from the vault itself: byte snapshots before/after a turn, folder children by the 1.1.0 tree rules,
//! date-scoped note sets. Works the same on the replica and on the owner-vault clone (nothing hard-coded).

use crate::util::{date_in_name, leaf, note_date, parent};
use chrono::NaiveDate;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// Every file (NFC rel path → bytes) and folder of a vault, `.git` excluded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub files: BTreeMap<String, Vec<u8>>,
    pub dirs: BTreeSet<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Diff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
    pub dirs_added: Vec<String>,
    pub dirs_removed: Vec<String>,
}

impl Diff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.modified.is_empty()
            && self.dirs_added.is_empty()
            && self.dirs_removed.is_empty()
    }
}

fn hidden_or_assets(seg: &str) -> bool {
    seg.starts_with('.') || seg == "assets"
}

/// Visible in the tree (1.1.0 rules): no hidden segment, no `assets` dir.
pub fn visible(rel: &str) -> bool {
    !rel.split('/').any(hidden_or_assets)
}

pub fn is_md(rel: &str) -> bool {
    // Byte slice via `get`: a multi-byte char right before the end (e.g. «…ре») is not an `.md` suffix, not a panic.
    rel.len() > 3 && rel.get(rel.len() - 3..).is_some_and(|ext| ext.eq_ignore_ascii_case(".md"))
}

impl Snapshot {
    pub fn take(root: &Path) -> io::Result<Snapshot> {
        let mut s = Snapshot::default();
        let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
        while let Some((dir, rel)) = stack.pop() {
            for e in fs::read_dir(&dir)? {
                let e = e?;
                let name = nfc(&e.file_name().to_string_lossy());
                if rel.is_empty() && name == ".git" {
                    continue;
                }
                let child = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
                let ft = e.file_type()?;
                if ft.is_dir() {
                    s.dirs.insert(child.clone());
                    stack.push((e.path(), child));
                } else if ft.is_file() {
                    s.files.insert(child, fs::read(e.path())?);
                }
            }
        }
        Ok(s)
    }

    pub fn diff(&self, after: &Snapshot) -> Diff {
        let mut d = Diff::default();
        for (p, b) in &self.files {
            match after.files.get(p) {
                None => d.removed.push(p.clone()),
                Some(a) if a != b => d.modified.push(p.clone()),
                _ => {}
            }
        }
        d.added = after.files.keys().filter(|p| !self.files.contains_key(*p)).cloned().collect();
        d.dirs_added = after.dirs.difference(&self.dirs).cloned().collect();
        d.dirs_removed = self.dirs.difference(&after.dirs).cloned().collect();
        d
    }

    pub fn exists(&self, rel: &str) -> bool {
        let rel = nfc(rel.trim_matches('/'));
        rel.is_empty() || self.files.contains_key(&rel) || self.dirs.contains(&rel)
    }

    pub fn text(&self, rel: &str) -> Option<&str> {
        self.files.get(&nfc(rel)).and_then(|b| std::str::from_utf8(b).ok())
    }

    /// Direct children of a folder by the tree rules (folders + `.md` notes), sorted.
    pub fn children(&self, folder: &str) -> Vec<Child> {
        let folder = nfc(folder.trim_matches('/'));
        let mut out: Vec<Child> = self
            .dirs
            .iter()
            .filter(|d| parent(d) == folder && visible(d))
            .map(|d| Child { path: d.clone(), name: leaf(d).to_string(), is_dir: true })
            .chain(
                self.files
                    .keys()
                    .filter(|f| parent(f) == folder && visible(f) && is_md(f))
                    .map(|f| Child { path: f.clone(), name: leaf(f)[..leaf(f).len() - 3].to_string(), is_dir: false }),
            )
            .collect();
        out.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        out
    }

    /// Visible notes.
    pub fn notes(&self) -> impl Iterator<Item = (&String, &Vec<u8>)> {
        self.files.iter().filter(|(p, _)| visible(p) && is_md(p))
    }

    /// Notes dated in `[from, to]` (file name, `DD.MM.YYYY` parent folder or frontmatter `date`), optionally under a
    /// folder and containing a keyword (case-insensitive).
    pub fn notes_in_range(
        &self,
        from: NaiveDate,
        to: NaiveDate,
        under: Option<&str>,
        keyword: Option<&str>,
    ) -> Vec<String> {
        let under = under.map(|u| nfc(u.trim_matches('/')));
        let kw = keyword.map(str::to_lowercase);
        self.notes()
            .filter(|(p, _)| under.as_ref().is_none_or(|u| p.starts_with(&format!("{u}/"))))
            .filter_map(|(p, b)| {
                let text = std::str::from_utf8(b).unwrap_or("");
                let d = note_date(p).or_else(|| frontmatter_date(text))?;
                let in_range = d >= from && d <= to;
                let kw_ok = kw.as_ref().is_none_or(|k| text.to_lowercase().contains(k));
                (in_range && kw_ok).then(|| p.clone())
            })
            .collect()
    }

    /// Notes containing the keyword (any date) — for "nothing outside the range" checks.
    pub fn notes_with_keyword(&self, keyword: &str) -> Vec<String> {
        let k = keyword.to_lowercase();
        self.notes()
            .filter(|(_, b)| std::str::from_utf8(b).is_ok_and(|t| t.to_lowercase().contains(&k)))
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// Note stems (display names) → paths, for wikilink checks.
    pub fn stems(&self) -> BTreeMap<String, Vec<String>> {
        let mut m: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (p, _) in self.notes() {
            let l = leaf(p);
            m.entry(l[..l.len() - 3].to_lowercase()).or_default().push(p.clone());
        }
        m
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Child {
    pub path: String,
    /// Folder name or note stem.
    pub name: String,
    pub is_dir: bool,
}

/// `date:` from YAML frontmatter (first block only).
pub fn frontmatter_date(text: &str) -> Option<NaiveDate> {
    let rest = text.strip_prefix("---\n")?;
    let end = rest.find("\n---")?;
    rest[..end].lines().find_map(|l| {
        let v = l.strip_prefix("date:")?.trim().trim_matches(|c| c == '"' || c == '\'');
        NaiveDate::parse_from_str(v.get(..10)?, "%Y-%m-%d").ok().or_else(|| date_in_name(v))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_children_and_dates() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("A/Meetings/11.12.2026")).unwrap();
        fs::create_dir_all(r.join(".obsidian")).unwrap();
        fs::create_dir_all(r.join("A/assets")).unwrap();
        fs::write(r.join("A/Meetings/11.12.2026/Sync.md"), "x").unwrap();
        fs::write(r.join("A/Meetings/2026-11-03 — Plan.md"), "Атлас").unwrap();
        fs::write(r.join("A/Meetings/notes.txt"), "x").unwrap();
        fs::write(r.join("A/Lesson.md"), "---\ndate: 2026-11-20\n---\n# L\nатлас").unwrap();
        let s = Snapshot::take(r).unwrap();
        let ch = s.children("A/Meetings");
        assert_eq!(ch.len(), 2);
        assert!(ch[0].is_dir && ch[1].name == "2026-11-03 — Plan");
        let nov = |kw| {
            s.notes_in_range(
                NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(),
                NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
                None,
                kw,
            )
        };
        assert_eq!(nov(Some("атлас")).len(), 2);
        assert_eq!(nov(None).len(), 2);
        let mut after = s.clone();
        after.files.remove("A/Lesson.md");
        let d = s.diff(&after);
        assert_eq!(d.removed, vec!["A/Lesson.md".to_string()]);
    }
}

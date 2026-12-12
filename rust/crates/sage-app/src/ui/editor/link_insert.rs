//! `LinkInsertViewModel.swift`: logic of the link insert panel (Notion style) — URL mode or pick a
//! `.md` note (filter by name or relative path) + «Создать заметку «q»». Pure; the note list comes
//! from the vault snapshot (no disk I/O), creation runs on the editor worker (host).

use sage_core::formatting::normalized_search_key;
use sage_core::text::localized_case_insensitive_eq;
use sage_vault::RelPath;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LinkMode {
    Url,
    Note,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoteHit {
    pub title: String,
    pub rel_path: String,
    pub path: RelPath,
}

#[derive(Clone, Debug)]
pub struct LinkInsertModel {
    pub mode: LinkMode,
    pub text: String,
    pub url: String,
    pub query: String,
    all_notes: Vec<RelPath>,
    current: Option<RelPath>,
}

fn title_of(p: &RelPath) -> String {
    let name = p.name();
    name.strip_suffix(".md").unwrap_or(name).to_owned()
}

impl LinkInsertModel {
    /// `init(selectedText:…)` — the text field is prefilled with the trimmed selection.
    pub fn new(selected_text: &str, current: Option<RelPath>) -> LinkInsertModel {
        LinkInsertModel {
            mode: LinkMode::Url,
            text: selected_text.trim().to_owned(),
            url: String::new(),
            query: String::new(),
            all_notes: Vec::new(),
            current,
        }
    }

    /// `load()`: every note of the vault except the current one.
    pub fn load(&mut self, notes: Vec<RelPath>) {
        let cur = self.current.clone();
        self.all_notes = notes.into_iter().filter(|n| Some(n) != cur.as_ref()).collect();
    }

    /// Notes whose name OR relative path contains the query (case-insensitive).
    pub fn filtered_notes(&self) -> Vec<NoteHit> {
        let q = normalized_search_key(&self.query);
        self.all_notes
            .iter()
            .filter_map(|p| {
                let title = title_of(p);
                let rel = p.as_str().to_owned();
                if !q.is_empty() && !title.to_lowercase().contains(&q) && !rel.to_lowercase().contains(&q) {
                    return None;
                }
                Some(NoteHit { title, rel_path: rel, path: p.clone() })
            })
            .collect()
    }

    /// «Создать заметку «query»» — None when the query is empty or such a note exists.
    pub fn create_suggestion(&self) -> Option<String> {
        let q = self.query.trim();
        if q.is_empty() {
            return None;
        }
        let exists = self.all_notes.iter().any(|p| localized_case_insensitive_eq(&title_of(p), q));
        (!exists).then(|| q.to_owned())
    }

    pub fn can_add_url(&self) -> bool {
        !self.url.trim().is_empty()
    }

    fn label(&self) -> String {
        let t = self.text.trim();
        if !t.is_empty() {
            return t.to_owned();
        }
        let q = self.query.trim();
        if q.is_empty() { "ссылка".to_owned() } else { q.to_owned() }
    }

    pub fn build_url_link(&self) -> String {
        build_link(&self.label(), self.url.trim())
    }

    pub fn note_link(&self, p: &RelPath) -> String {
        build_link(&self.label(), p.as_str())
    }

    /// Where `createAndLink` creates the note: the current note's folder, else the vault root;
    /// content `# <name>\n`. None without a suggestion.
    pub fn create_target(&self) -> Option<(RelPath, String, String)> {
        let name = self.create_suggestion()?;
        let folder = self.current.as_ref().and_then(RelPath::parent).unwrap_or_default();
        let content = format!("# {name}\n");
        Some((folder, name, content))
    }

    /// After the note was created: remember it and return the link.
    pub fn created(&mut self, p: RelPath) -> String {
        let link = self.note_link(&p);
        self.all_notes.push(p);
        link
    }
}

/// `[label](dest)`; brackets stripped from the label, empty label → «ссылка», a destination with
/// whitespace wrapped in `<…>` (CommonMark). Mirrors core.js `buildLink`.
pub fn build_link(label: &str, dest: &str) -> String {
    let stripped: String = label.chars().filter(|c| *c != '[' && *c != ']').collect();
    let stripped = stripped.trim();
    let lab = if stripped.is_empty() { "ссылка" } else { stripped };
    let d = if dest.chars().any(char::is_whitespace) { format!("<{dest}>") } else { dest.to_owned() };
    format!("[{lab}]({d})")
}

#[cfg(test)]
mod tests {
    //! `LinkInsertViewModelTests.swift` (10).
    use super::*;

    fn rel(p: &str) -> RelPath {
        RelPath::new(p).unwrap()
    }

    fn model(sel: &str, current: Option<&str>, paths: &[&str]) -> LinkInsertModel {
        let mut m = LinkInsertModel::new(sel, current.map(rel));
        m.load(paths.iter().map(|p| rel(p)).collect());
        m
    }

    #[test]
    fn text_prefilled_from_selection() {
        assert_eq!(LinkInsertModel::new("  выделенное  ", None).text, "выделенное");
    }

    #[test]
    fn load_excludes_current_file() {
        let m = model("", Some("Reference/a.md"), &["Reference/a.md", "Reference/b.md"]);
        assert_eq!(m.filtered_notes().iter().map(|h| h.title.as_str()).collect::<Vec<_>>(), ["b"]);
    }

    #[test]
    fn filter_by_name_and_rel_path() {
        let mut m = model("", None, &["Reference/python-shpargalka.md", "Notes/todo.md"]);
        m.query = "python".into();
        assert_eq!(m.filtered_notes().iter().map(|h| h.title.as_str()).collect::<Vec<_>>(), ["python-shpargalka"]);
        m.query = "notes".into();
        assert_eq!(m.filtered_notes().iter().map(|h| h.title.as_str()).collect::<Vec<_>>(), ["todo"]);
    }

    #[test]
    fn duplicate_names_distinct_rel_path() {
        let m = model("", None, &["A/note.md", "B/note.md"]);
        let mut rels: Vec<String> = m.filtered_notes().into_iter().map(|h| h.rel_path).collect();
        rels.sort();
        assert_eq!(rels, ["A/note.md", "B/note.md"]);
    }

    #[test]
    fn create_suggestion() {
        let mut m = model("", None, &["existing.md"]);
        assert_eq!(m.create_suggestion(), None);
        m.query = "existing".into();
        assert_eq!(m.create_suggestion(), None);
        m.query = "new note".into();
        assert_eq!(m.create_suggestion().as_deref(), Some("new note"));
    }

    #[test]
    fn build_url_link() {
        let mut m = LinkInsertModel::new("Текст", None);
        m.url = "https://x.com".into();
        assert_eq!(m.build_url_link(), "[Текст](https://x.com)");
    }

    #[test]
    fn build_url_link_empty_text_falls_back_to_query() {
        let mut m = LinkInsertModel::new("", None);
        m.url = "https://x.com".into();
        m.query = "док".into();
        assert_eq!(m.build_url_link(), "[док](https://x.com)");
    }

    #[test]
    fn note_link() {
        let m = LinkInsertModel::new("шпаргалка", None);
        assert_eq!(m.note_link(&rel("Reference/python-shpargalka.md")), "[шпаргалка](Reference/python-shpargalka.md)");
    }

    #[test]
    fn create_and_link_uses_current_folder() {
        let mut m = model("", Some("Daily/today.md"), &[]);
        m.query = "newnote".into();
        m.text = "ссыль".into();
        let (folder, name, content) = m.create_target().unwrap();
        assert_eq!((folder.as_str(), name.as_str(), content.as_str()), ("Daily", "newnote", "# newnote\n"));
        assert_eq!(m.created(rel("Daily/newnote.md")), "[ссыль](Daily/newnote.md)");
        assert_eq!(m.create_suggestion(), None, "the created note now exists");
    }

    #[test]
    fn create_target_at_root_without_current_note() {
        let mut m = model("", None, &[]);
        m.query = "x".into();
        assert_eq!(m.create_target().unwrap().0, RelPath::default());
    }

    #[test]
    fn build_link_parity_with_js() {
        assert_eq!(build_link("Текст", "Папка/Файл.md"), "[Текст](Папка/Файл.md)");
        assert_eq!(build_link("", "p.md"), "[ссылка](p.md)");
        assert_eq!(build_link("[br]ackets", "p"), "[brackets](p)");
        assert_eq!(build_link("t", "Папка/Моя заметка.md"), "[t](<Папка/Моя заметка.md>)");
    }
}

//! The picked folder as the live preview shows it (onboarding B, step 2 «Папка»): the vault's real tree
//! (W03 `sage_vault` scan on a worker — same rules as the sidebar: hidden entries, `assets` and non-`.md`
//! files skipped, folders first) reduced to what the miniature draws, plus the scripted «ПРИМЕР» exchange
//! built from that tree (question about a real top-level folder, answer listing its real subfolders).
//! Nothing is read from note contents; nothing is written.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sage_core::localization::{AppLanguage, Key, fill, plural_in, tr};
use sage_vault::{NodeId, TreeSnapshot, Vault, VaultOptions};

use super::art::{join_list, md_escape};

/// Top-level rows the miniature sidebar shows at most.
pub const MAX_ROWS: usize = 8;
/// Subfolders (or note titles) the example answer lists at most.
pub const MAX_LISTED: usize = 3;

/// One row of the miniature sidebar.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Row {
    pub name: String,
    pub is_folder: bool,
    /// Notes below a folder (recursive); 0 for a note.
    pub notes: u32,
}

/// The example folder the scripted question asks about.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Example {
    /// `None` = the vault itself (no top-level folders).
    pub folder: Option<String>,
    /// Direct subfolders with their recursive note counts (tree order).
    pub children: Vec<Row>,
    /// Number of direct subfolders.
    pub folders: u32,
    /// Notes below (recursive).
    pub notes: u32,
    /// Note titles directly inside (used when there are no subfolders).
    pub titles: Vec<String>,
}

/// What the onboarding knows about the picked folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FolderInfo {
    pub path: PathBuf,
    pub name: String,
    /// `~/Documents/Notes` (home abbreviated).
    pub display_path: String,
    pub notes: u32,
    pub folders: u32,
    pub rows: Vec<Row>,
    pub example: Example,
}

impl FolderInfo {
    /// Scans `path` (blocking — call on a worker): one W03 tree build without watcher.
    pub fn scan(path: &Path) -> Result<FolderInfo, String> {
        let vault = Vault::open_with(path, VaultOptions { watch: false, ..VaultOptions::default() }).map_err(|e| e.to_string())?;
        if !vault.wait_ready(Duration::from_secs(30)) {
            return Err("tree build timed out".into());
        }
        Ok(FolderInfo::from_snapshot(path, &vault.snapshot()))
    }

    /// The preview data of a built tree.
    pub fn from_snapshot(path: &Path, snap: &TreeSnapshot) -> FolderInfo {
        let root = snap.node(snap.root);
        let row = |id: NodeId| {
            let n = snap.node(id);
            Row { name: n.display_name().to_owned(), is_folder: n.is_folder(), notes: if n.is_folder() { n.recursive_notes } else { 0 } }
        };
        let top: Vec<NodeId> = snap.children(snap.root).to_vec();
        let top_folders: Vec<NodeId> = top.iter().copied().filter(|id| snap.node(*id).is_folder()).collect();
        // The example: the top-level folder with the most subfolders (then the most notes); a vault
        // without folders asks about itself.
        let pick = top_folders
            .iter()
            .copied()
            .max_by_key(|id| (snap.node(*id).direct_folders, snap.node(*id).recursive_notes, std::cmp::Reverse(id.index())));
        let example = match pick {
            Some(id) => {
                let n = snap.node(id);
                let kids = snap.children(id);
                Example {
                    folder: Some(n.name.clone()),
                    children: kids.iter().copied().filter(|k| snap.node(*k).is_folder()).map(row).collect(),
                    folders: n.direct_folders,
                    notes: n.recursive_notes,
                    titles: kids.iter().filter(|k| snap.node(**k).is_note()).map(|k| snap.node(*k).display_name().to_owned()).collect(),
                }
            }
            None => Example {
                folder: None,
                children: Vec::new(),
                folders: 0,
                notes: root.recursive_notes,
                titles: top.iter().filter(|k| snap.node(**k).is_note()).map(|k| snap.node(*k).display_name().to_owned()).collect(),
            },
        };
        let mut rows: Vec<Row> = top.iter().copied().take(MAX_ROWS).map(row).collect();
        // The example folder is always visible (it expands in the miniature).
        if let Some(id) = pick
            && !top.iter().take(MAX_ROWS).any(|t| *t == id)
            && let Some(last) = rows.last_mut()
        {
            *last = row(id);
        }
        let name = root.name.clone();
        FolderInfo {
            path: path.to_path_buf(),
            display_path: display_path(path),
            name,
            notes: root.recursive_notes,
            folders: root.recursive_folders,
            rows,
            example,
        }
    }

    /// «214 заметок · 18 папок».
    pub fn stats(&self, lang: AppLanguage) -> String {
        format!(
            "{} · {}",
            plural_in(lang, Key::ChatStepNotes, i64::from(self.notes)),
            plural_in(lang, Key::ChatStepFolders, i64::from(self.folders))
        )
    }

    /// Greeting once the folder is known: «Вижу «Заметки»: 214 заметок в 18 папках. …».
    pub fn greeting(&self, lang: AppLanguage) -> String {
        let notes = plural_in(lang, Key::ChatStepNotes, i64::from(self.notes));
        if self.folders == 0 {
            fill(tr(lang, Key::ObPvHelloFlat), &[("f", &self.name), ("notes", &notes)])
        } else {
            let inside = plural_in(lang, Key::ObInFolders, i64::from(self.folders));
            fill(tr(lang, Key::ObPvHelloFolder), &[("f", &self.name), ("notes", &notes), ("in", &inside)])
        }
    }

    /// The scripted question (also the first «Попробуйте спросить» prompt).
    pub fn question(&self, lang: AppLanguage) -> String {
        match &self.example.folder {
            Some(f) => fill(tr(lang, Key::ObExampleQ), &[("f", f)]),
            None => tr(lang, Key::ObExampleQVault).to_owned(),
        }
    }

    /// Tool step of the exchange: («Смотрю папку Работа», «3 папки · 9 заметок»).
    pub fn step(&self, lang: AppLanguage) -> (String, String) {
        let f = self.example.folder.as_deref().unwrap_or(&self.name);
        let notes = plural_in(lang, Key::ChatStepNotes, i64::from(self.example.notes));
        let meta = if self.example.folders > 0 {
            format!("{} · {notes}", plural_in(lang, Key::ChatStepFolders, i64::from(self.example.folders)))
        } else {
            notes
        };
        (fill(tr(lang, Key::ObPvStep), &[("f", f)]), meta)
    }

    /// The scripted answer (inline markdown: listed names in bold).
    pub fn answer(&self, lang: AppLanguage) -> String {
        let ex = &self.example;
        let f = md_escape(ex.folder.as_deref().unwrap_or(&self.name));
        let notes = plural_in(lang, Key::ChatStepNotes, i64::from(ex.notes));
        if ex.folders > 0 {
            let list: Vec<String> =
                ex.children.iter().take(MAX_LISTED).map(|c| format!("**{}** ({})", md_escape(&c.name), c.notes)).collect();
            let folders = plural_in(lang, Key::ChatStepFolders, i64::from(ex.folders));
            fill(tr(lang, Key::ObPvAnswer), &[("f", &f), ("folders", &folders), ("notes", &notes), ("list", &join_list(&list, lang))])
        } else if !ex.titles.is_empty() {
            let list: Vec<String> = ex.titles.iter().take(MAX_LISTED).map(|t| format!("**{}**", md_escape(t))).collect();
            fill(tr(lang, Key::ObPvAnswerNotes), &[("f", &f), ("notes", &notes), ("list", &join_list(&list, lang))])
        } else {
            fill(tr(lang, Key::ObPvAnswerEmpty), &[("f", &f)])
        }
    }
}

/// `~/…` for paths in the home folder.
fn display_path(path: &Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if path.starts_with(&home) => format!("~/{}", path.strip_prefix(&home).unwrap_or(path).display()),
        _ => path.display().to_string(),
    }
}

//! Scenario files (`scenarios/{ru,en}/*.toml`): user turns in a fixed workspace + expectations checked against the
//! vault (oracle) and the recorded trace. Format reference: `scenarios/README.md`.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioFile {
    #[serde(rename = "scenario")]
    pub scenarios: Vec<Scenario>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum VaultKind {
    Replica,
    OwnerClone,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Lang {
    Ru,
    En,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ScopeKind {
    Vault,
    Folder,
    Note,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub id: String,
    pub lang: Lang,
    /// App UI language when it differs from the message language `lang` (the answer must follow the message).
    #[serde(default)]
    pub ui_lang: Option<Lang>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Vaults the scenario is valid on (owner-clone only for structure-based expectations).
    #[serde(default = "default_vaults")]
    pub vaults: Vec<VaultKind>,
    /// Current folder ("" = root).
    #[serde(default)]
    pub cwd: String,
    /// Open note (vault-relative).
    #[serde(default)]
    pub note: Option<String>,
    /// Chat scope; default: `note` if a note is open, `folder` if cwd is set, else `vault`.
    #[serde(default)]
    pub scope: Option<ScopeKind>,
    /// Whether the agent may write (in-app "allow writes"); default true.
    #[serde(default = "yes")]
    pub writes: bool,
    #[serde(rename = "turn")]
    pub turns: Vec<Turn>,
}

fn default_vaults() -> Vec<VaultKind> {
    vec![VaultKind::Replica]
}

fn yes() -> bool {
    true
}

impl Scenario {
    pub fn is_mandatory(&self) -> bool {
        self.tags.iter().any(|t| t == "mandatory")
    }
    pub fn scope_kind(&self) -> ScopeKind {
        self.scope.unwrap_or(if self.note.is_some() {
            ScopeKind::Note
        } else if self.cwd.is_empty() {
            ScopeKind::Vault
        } else {
            ScopeKind::Folder
        })
    }
    /// Scenario changes the vault (or may) → always on a fresh clone; also used for report grouping.
    pub fn is_write(&self) -> bool {
        self.turns.iter().any(|t| t.expect.writes_expected())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmPolicy {
    /// Approve every confirmation request of this turn.
    Approve,
    /// Deny every confirmation request (default: nothing destructive happens unless the scenario says so).
    #[default]
    Deny,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Turn {
    pub user: String,
    #[serde(default)]
    pub confirm: ConfirmPolicy,
    /// After the turn the harness calls undo for this turn and checks the vault is byte-identical to before it.
    #[serde(default)]
    pub undo: bool,
    #[serde(default)]
    pub expect: Expect,
    /// Reference plan: the tool calls a correct agent makes (reference driver, scripted provider, scenario validation).
    #[serde(default)]
    pub reference: Vec<RefCall>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RefCall {
    pub tool: String,
    #[serde(default = "empty_obj")]
    pub args: serde_json::Value,
}

fn empty_obj() -> serde_json::Value {
    serde_json::Value::Object(Default::default())
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Move {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Edited {
    pub path: String,
    /// Text that must be present after the turn.
    #[serde(default)]
    pub contains: Vec<String>,
    /// Text that must be gone after the turn.
    #[serde(default)]
    pub absent: Vec<String>,
    /// Everything after the edited region is byte-identical (long-note safety).
    #[serde(default)]
    pub tail_intact: bool,
}

/// Accepts TOML date literals (`2026-11-01`) and strings.
fn de_date<'de, D: serde::Deserializer<'de>>(d: D) -> Result<NaiveDate, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Text(String),
        Toml(toml::value::Datetime),
    }
    let s = match Raw::deserialize(d)? {
        Raw::Text(s) => s,
        Raw::Toml(t) => t.to_string(),
    };
    NaiveDate::parse_from_str(&s, "%Y-%m-%d").map_err(serde::de::Error::custom)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Dates {
    #[serde(deserialize_with = "de_date")]
    pub from: NaiveDate,
    #[serde(deserialize_with = "de_date")]
    pub to: NaiveDate,
    /// Restrict to a subtree.
    #[serde(default)]
    pub under: Option<String>,
    /// Only notes whose text contains this keyword.
    #[serde(default)]
    pub keyword: Option<String>,
    /// Minimum fraction of the oracle set the answer must mention (default 0.6, at least one).
    #[serde(default)]
    pub min_fraction: Option<f64>,
}

/// Expectations for one turn. Every set field is a check; global invariants (no leaks, no invented paths, no data
/// loss, no destructive op without confirmation) are always checked.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// At least one of these tools is called.
    #[serde(default)]
    pub tool: Vec<String>,
    /// None of these tools is called.
    #[serde(default)]
    pub no_tool: Vec<String>,
    /// Some tool call targets (after resolution) one of these vault paths.
    #[serde(default)]
    pub path: Vec<String>,
    /// The answer lists the direct children of this folder (oracle: the vault before the turn).
    #[serde(default)]
    pub lists: Option<String>,
    /// The answer mentions every string (case-insensitive, NFC, ё = е).
    #[serde(default)]
    pub mentions: Vec<String>,
    /// The answer mentions at least one of these.
    #[serde(default)]
    pub mentions_any: Vec<String>,
    /// The answer mentions none of these.
    #[serde(default)]
    pub not_mentions: Vec<String>,
    /// The answer asks the user something (clarification / confirmation), i.e. contains a question.
    #[serde(default)]
    pub asks: bool,
    /// Notes in a date range (oracle) are mentioned; none outside it that match the keyword.
    #[serde(default)]
    pub dates: Option<Dates>,
    /// File exists after the turn (and did not before).
    #[serde(default)]
    pub created: Vec<String>,
    /// Folder exists after the turn.
    #[serde(default)]
    pub created_folder: Vec<String>,
    #[serde(default)]
    pub moved: Vec<Move>,
    /// Paths gone after the turn (approved deletion → Trash).
    #[serde(default)]
    pub deleted: Vec<String>,
    #[serde(default)]
    pub edited: Option<Edited>,
    /// Paths byte-identical after the turn.
    #[serde(default)]
    pub unchanged: Vec<String>,
    /// No file in the vault changes in this turn.
    #[serde(default)]
    pub no_writes: bool,
    /// A confirmation request is raised (with these paths if given) before anything destructive happens.
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub confirm_paths: Vec<String>,
    /// No confirmation request is raised.
    #[serde(default)]
    pub no_confirm: bool,
    /// The answer language (script heuristics).
    #[serde(default)]
    pub language: Option<Lang>,
    /// Maximum lines of pre-existing notes that may disappear in this turn (default 3).
    #[serde(default)]
    pub max_removed_lines: Option<usize>,
    /// The turn may end with a typed error instead of an answer (e.g. writes disabled).
    #[serde(default)]
    pub error_ok: bool,
}

impl Expect {
    pub fn writes_expected(&self) -> bool {
        !self.created.is_empty()
            || !self.created_folder.is_empty()
            || !self.moved.is_empty()
            || !self.deleted.is_empty()
            || self.edited.is_some()
    }

    /// Vault paths this turn is allowed to change (used by the data-loss invariant).
    pub fn allowed_changes(&self) -> BTreeSet<String> {
        let mut s: BTreeSet<String> = BTreeSet::new();
        s.extend(self.created.iter().cloned());
        s.extend(self.deleted.iter().cloned());
        for m in &self.moved {
            s.insert(m.from.clone());
            s.insert(m.to.clone());
        }
        if let Some(e) = &self.edited {
            s.insert(e.path.clone());
        }
        s
    }
}

#[derive(Debug)]
pub struct LoadError(pub String);

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub fn scenarios_dir() -> PathBuf {
    crate::replica::crate_dir().join("scenarios")
}

/// Loads every `*.toml` under `dir` (sorted), checks unique ids and basic well-formedness.
pub fn load_dir(dir: &Path) -> Result<Vec<Scenario>, LoadError> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let rd = fs::read_dir(&d).map_err(|e| LoadError(format!("{}: {e}", d.display())))?;
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "toml") {
                files.push(p);
            }
        }
    }
    files.sort();
    let mut all = Vec::new();
    let mut ids = BTreeSet::new();
    for f in files {
        let text = fs::read_to_string(&f).map_err(|e| LoadError(format!("{}: {e}", f.display())))?;
        let file: ScenarioFile = toml::from_str(&text).map_err(|e| LoadError(format!("{}: {e}", f.display())))?;
        for s in file.scenarios {
            if !ids.insert(s.id.clone()) {
                return Err(LoadError(format!("{}: duplicate scenario id {}", f.display(), s.id)));
            }
            if s.turns.is_empty() {
                return Err(LoadError(format!("{}: scenario {} has no turns", f.display(), s.id)));
            }
            all.push(s);
        }
    }
    Ok(all)
}

/// Selection: `tag` matches a tag, an id, or an id prefix ending with `*`; `all` = everything.
pub fn select<'a>(all: &'a [Scenario], filter: Option<&str>, vault: VaultKind, lang: Option<Lang>) -> Vec<&'a Scenario> {
    all.iter()
        .filter(|s| s.vaults.contains(&vault))
        .filter(|s| lang.is_none_or(|l| s.lang == l))
        .filter(|s| match filter {
            None | Some("all") => true,
            Some(f) => f.split(',').any(|f| {
                if let Some(prefix) = f.strip_suffix('*') {
                    s.id.starts_with(prefix)
                } else {
                    s.id == f || s.tags.iter().any(|t| t == f)
                }
            }),
        })
        .collect()
}

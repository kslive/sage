//! Where a tool call runs: the vault, the user's location, permissions, clock.

use chrono::{DateTime, FixedOffset};
use kit_platform::http::CancelToken;
use sage_core::localization::AppLanguage;
use sage_vault::search::SearchIndex;
use sage_vault::{RelPath, Vault};

use crate::journal::Journal;
use crate::types::{Permissions, Scope, Selection, SortOrder, TurnId};

/// Borrowed per-call context (`ARCHITECTURE.md` §6.5). Build one from an owned [`TurnBinding`]
/// with [`TurnBinding::ctx`].
pub struct ToolCtx<'a> {
    pub vault: &'a Vault,
    pub index: &'a SearchIndex,
    pub journal: Option<&'a Journal>,
    /// Current folder: tools without a path act here; relative paths resolve from here.
    pub cwd: RelPath,
    pub current_note: Option<RelPath>,
    pub selection: Option<Selection>,
    pub scope: Scope,
    pub permissions: Permissions,
    pub turn: Option<TurnId>,
    /// Chat session id (journal records it).
    pub session: Option<String>,
    pub now: DateTime<FixedOffset>,
    pub language: AppLanguage,
    pub sidebar_sort: SortOrder,
    pub cancel: &'a CancelToken,
}

/// Owned per-turn binding (the agent loop keeps it for the whole turn on its worker thread).
#[derive(Clone)]
pub struct TurnBinding {
    pub vault: Vault,
    pub index: SearchIndex,
    pub journal: Option<Journal>,
    pub cwd: RelPath,
    pub current_note: Option<RelPath>,
    pub selection: Option<Selection>,
    pub scope: Scope,
    pub permissions: Permissions,
    pub turn: Option<TurnId>,
    pub session: Option<String>,
    pub now: DateTime<FixedOffset>,
    pub language: AppLanguage,
    pub sidebar_sort: SortOrder,
    pub cancel: CancelToken,
}

impl TurnBinding {
    /// Root cwd, vault scope, writes allowed (`Permissions::Test`), no journal, English, a fresh turn id.
    pub fn new(vault: Vault, index: SearchIndex, now: DateTime<FixedOffset>) -> TurnBinding {
        TurnBinding {
            vault,
            index,
            journal: None,
            cwd: RelPath::root(),
            current_note: None,
            selection: None,
            scope: Scope::Vault,
            permissions: Permissions::Test,
            turn: Some(TurnId::new()),
            session: None,
            now,
            language: AppLanguage::En,
            sidebar_sort: SortOrder::Name,
            cancel: CancelToken::new(),
        }
    }

    /// Sets the location from the chat scope: a folder scope → cwd = folder; a note scope → cwd =
    /// its folder and current note = the note.
    pub fn with_scope(mut self, scope: Scope) -> TurnBinding {
        match &scope {
            Scope::Vault => {}
            Scope::Folder(p) => self.cwd = p.clone(),
            Scope::Note(p) => {
                self.cwd = p.parent().unwrap_or_else(RelPath::root);
                self.current_note = Some(p.clone());
            }
        }
        self.scope = scope;
        self
    }

    pub fn ctx(&self) -> ToolCtx<'_> {
        ToolCtx {
            vault: &self.vault,
            index: &self.index,
            journal: self.journal.as_ref(),
            cwd: self.cwd.clone(),
            current_note: self.current_note.clone(),
            selection: self.selection.clone(),
            scope: self.scope.clone(),
            permissions: self.permissions,
            turn: self.turn.clone(),
            session: self.session.clone(),
            now: self.now,
            language: self.language,
            sidebar_sort: self.sidebar_sort,
            cancel: &self.cancel,
        }
    }
}

impl ToolCtx<'_> {
    /// The folder a scoped search/date query defaults to (folder scope only).
    pub(crate) fn scope_folder(&self) -> Option<RelPath> {
        match &self.scope {
            Scope::Folder(p) if !p.is_root() => Some(p.clone()),
            _ => None,
        }
    }
}

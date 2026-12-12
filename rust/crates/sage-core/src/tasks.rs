//! Background AI task registry state (`AITaskRegistry.swift`, `AITaskModels.swift`): one entry per
//! chat/inline key with running → ready-unread / error phases. Single-threaded state owned by the
//! app model on the main thread; `sage-ai` reports start/finish/fail through it.

use std::collections::HashMap;
use std::time::SystemTime;

use crate::chat_model::ChatContext;

/// Phase of a background task.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AITaskPhase {
    Running,
    ReadyUnread,
    Error,
}

/// How to open a task from a toast/indicator (resolved by the app router).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AITaskRoute {
    OpenChat(ChatContext),
    OpenInline { path: String },
    OpenUpdates,
    RestartUpdate,
}

/// Canonical task key; [`AITaskKey::raw`] matches the app's chat key scheme
/// (`vault` / `file:<path>` / `folder:<path>` / `selection:<name>`) plus `inline:<path>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AITaskKey {
    Chat(ChatContext),
    Inline { path: String },
}

impl AITaskKey {
    pub fn chat(ctx: ChatContext) -> AITaskKey {
        AITaskKey::Chat(ctx)
    }

    pub fn inline(path: impl Into<String>) -> AITaskKey {
        AITaskKey::Inline { path: path.into() }
    }

    pub fn raw(&self) -> String {
        match self {
            AITaskKey::Chat(ChatContext::Vault) => "vault".to_owned(),
            AITaskKey::Chat(ChatContext::File { path, .. }) => format!("file:{path}"),
            AITaskKey::Chat(ChatContext::Folder { path, .. }) => format!("folder:{path}"),
            AITaskKey::Chat(ChatContext::Selection { file_name }) => {
                format!("selection:{file_name}")
            }
            AITaskKey::Inline { path } => format!("inline:{path}"),
        }
    }
}

/// Registry entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AITaskEntry {
    pub phase: AITaskPhase,
    pub label: String,
    pub route: AITaskRoute,
    pub updated_at: SystemTime,
}

/// Toast «Открыть» action without a closure (`ToastAction`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToastAction {
    pub label: String,
    pub route: AITaskRoute,
}

/// The registry (`AITaskRegistry`), keyed by [`AITaskKey::raw`].
#[derive(Clone, Debug, Default)]
pub struct AITaskRegistry {
    entries: HashMap<String, AITaskEntry>,
}

impl AITaskRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &HashMap<String, AITaskEntry> {
        &self.entries
    }

    /// Starts (or restarts) a task: phase running.
    pub fn started(&mut self, key: &AITaskKey, label: impl Into<String>, route: AITaskRoute) {
        self.entries.insert(
            key.raw(),
            AITaskEntry {
                phase: AITaskPhase::Running,
                label: label.into(),
                route,
                updated_at: SystemTime::now(),
            },
        );
    }

    /// Running → ready-unread (no-op without an entry).
    pub fn finished(&mut self, key: &AITaskKey) {
        self.transition(key, AITaskPhase::ReadyUnread);
    }

    /// → error (no-op without an entry).
    pub fn failed(&mut self, key: &AITaskKey) {
        self.transition(key, AITaskPhase::Error);
    }

    fn transition(&mut self, key: &AITaskKey, phase: AITaskPhase) {
        if let Some(e) = self.entries.get_mut(&key.raw()) {
            e.phase = phase;
            e.updated_at = SystemTime::now();
        }
    }

    /// Seen → removed, except a running generation (navigation must not stop the spinner).
    pub fn mark_read(&mut self, key: &AITaskKey) {
        self.mark_read_raw(&key.raw());
    }

    pub fn mark_read_raw(&mut self, raw: &str) {
        if self
            .entries
            .get(raw)
            .is_some_and(|e| e.phase == AITaskPhase::Running)
        {
            return;
        }
        self.entries.remove(raw);
    }

    /// Removes the task even while running (user cancelled / deleted the chat).
    pub fn cancel(&mut self, key: &AITaskKey) {
        self.entries.remove(&key.raw());
    }

    pub fn phase(&self, key: &AITaskKey) -> Option<AITaskPhase> {
        self.entries.get(&key.raw()).map(|e| e.phase)
    }

    pub fn is_running(&self, key: &AITaskKey) -> bool {
        self.phase(key) == Some(AITaskPhase::Running)
    }

    pub fn is_ready_unread(&self, key: &AITaskKey) -> bool {
        self.phase(key) == Some(AITaskPhase::ReadyUnread)
    }

    /// Folder badge: its chat answered and is unread.
    pub fn folder_has_unread(&self, path: &str) -> bool {
        self.entries
            .get(&format!("folder:{path}"))
            .is_some_and(|e| e.phase == AITaskPhase::ReadyUnread)
    }

    /// Drops entries whose raw key fails `keep` (vault switch / deletions).
    pub fn prune(&mut self, keep: impl Fn(&str) -> bool) {
        self.entries.retain(|k, _| keep(k));
    }
}

#[cfg(test)]
mod tests {
    //! Port of `CoreKit/Tests/AITaskRegistryTests.swift` (8 tests).
    use super::*;

    fn file_key() -> AITaskKey {
        AITaskKey::inline("/v/a.md")
    }
    fn chat_key() -> AITaskKey {
        AITaskKey::chat(ChatContext::Vault)
    }
    fn inline_route() -> AITaskRoute {
        AITaskRoute::OpenInline {
            path: "/v/a.md".into(),
        }
    }

    #[test]
    fn test_key_raw_matches_chat_key_scheme() {
        assert_eq!(AITaskKey::chat(ChatContext::Vault).raw(), "vault");
        assert_eq!(
            AITaskKey::chat(ChatContext::File {
                name: "a".into(),
                path: "/v/a.md".into()
            })
            .raw(),
            "file:/v/a.md"
        );
        assert_eq!(
            AITaskKey::chat(ChatContext::Folder {
                name: "F".into(),
                file_count: 3,
                path: "/v/F".into()
            })
            .raw(),
            "folder:/v/F"
        );
        assert_eq!(
            AITaskKey::chat(ChatContext::Selection {
                file_name: "n.md".into()
            })
            .raw(),
            "selection:n.md"
        );
        assert_eq!(AITaskKey::inline("/v/a.md").raw(), "inline:/v/a.md");
    }

    #[test]
    fn test_transitions() {
        let mut r = AITaskRegistry::new();
        r.started(&file_key(), "a.md", inline_route());
        assert!(r.is_running(&file_key()));
        r.finished(&file_key());
        assert!(r.is_ready_unread(&file_key()));
        assert!(!r.is_running(&file_key()));
        r.mark_read(&file_key());
        assert_eq!(r.phase(&file_key()), None);
    }

    #[test]
    fn test_failed_sets_error() {
        let mut r = AITaskRegistry::new();
        r.started(
            &chat_key(),
            "vault",
            AITaskRoute::OpenChat(ChatContext::Vault),
        );
        r.failed(&chat_key());
        assert_eq!(r.phase(&chat_key()), Some(AITaskPhase::Error));
    }

    #[test]
    fn test_started_overwrites_back_to_running() {
        let mut r = AITaskRegistry::new();
        r.started(&file_key(), "a.md", inline_route());
        r.finished(&file_key());
        assert!(r.is_ready_unread(&file_key()));
        r.started(&file_key(), "a.md", inline_route());
        assert!(r.is_running(&file_key()));
    }

    #[test]
    fn test_finish_fail_mark_read_on_missing_are_no_ops() {
        let mut r = AITaskRegistry::new();
        r.finished(&file_key());
        r.failed(&file_key());
        r.mark_read(&file_key());
        assert!(r.entries().is_empty());
        assert_eq!(r.phase(&file_key()), None);
    }

    #[test]
    fn test_mark_read_keeps_running_but_cancel_clears() {
        let mut r = AITaskRegistry::new();
        r.started(&file_key(), "f", inline_route());
        r.mark_read(&file_key());
        assert_eq!(r.phase(&file_key()), Some(AITaskPhase::Running));
        r.cancel(&file_key());
        assert_eq!(r.phase(&file_key()), None);
        r.started(&file_key(), "f", inline_route());
        r.finished(&file_key());
        r.mark_read(&file_key());
        assert_eq!(r.phase(&file_key()), None);
    }

    #[test]
    fn test_folder_has_unread() {
        let mut r = AITaskRegistry::new();
        let ctx = ChatContext::Folder {
            name: "F".into(),
            file_count: 2,
            path: "/v/F".into(),
        };
        let folder = AITaskKey::chat(ctx.clone());
        r.started(&folder, "F/", AITaskRoute::OpenChat(ctx));
        assert!(!r.folder_has_unread("/v/F"));
        r.finished(&folder);
        assert!(r.folder_has_unread("/v/F"));
        assert!(!r.folder_has_unread("/v/Other"));
    }

    #[test]
    fn test_prune_removes_unkept() {
        let mut r = AITaskRegistry::new();
        r.started(&AITaskKey::inline("/v/a.md"), "a", inline_route());
        r.started(
            &AITaskKey::inline("/v/gone.md"),
            "g",
            AITaskRoute::OpenInline {
                path: "/v/gone.md".into(),
            },
        );
        r.prune(|k| k == "inline:/v/a.md");
        assert!(r.phase(&AITaskKey::inline("/v/a.md")).is_some());
        assert_eq!(r.phase(&AITaskKey::inline("/v/gone.md")), None);
    }
}

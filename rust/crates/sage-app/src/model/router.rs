//! `AppRouter` (`AppShellFeature/Sources/AppRouter.swift`): global navigation state, never persisted
//! (sidebar visibility, view, selection reset on launch).

use kit_ui::prelude::*;
use sage_core::chat_model::ChatContext;
pub use sage_core::sidebar_prefs::AppView;
use sage_vault::RelPath;

/// Settings tabs of the redesigned Settings (W17; 1.1.0 `SettingsTab` + Speech, no MCP).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SettingsTab {
    #[default]
    General,
    Ai,
    Speech,
    Appearance,
    Git,
    Updates,
    About,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 7] = [
        SettingsTab::General,
        SettingsTab::Ai,
        SettingsTab::Speech,
        SettingsTab::Appearance,
        SettingsTab::Git,
        SettingsTab::Updates,
        SettingsTab::About,
    ];

    pub fn raw(self) -> &'static str {
        match self {
            SettingsTab::General => "general",
            SettingsTab::Ai => "ai",
            SettingsTab::Speech => "speech",
            SettingsTab::Appearance => "appearance",
            SettingsTab::Git => "git",
            SettingsTab::Updates => "updates",
            SettingsTab::About => "about",
        }
    }

    pub fn from_raw(raw: &str) -> Option<SettingsTab> {
        SettingsTab::ALL.into_iter().find(|t| t.raw() == raw)
    }
}

/// Router state. Every field is a kit-ui `State`: a write re-renders the hosts on the next turn.
#[derive(Clone)]
pub struct Router {
    pub view: State<AppView>,
    /// `selectedFile` — the note open in the editor (vault-relative).
    pub selected: State<Option<RelPath>>,
    pub sidebar_open: State<bool>,
    pub search_open: State<bool>,
    pub settings_tab: State<SettingsTab>,
    /// `pendingChatContext ?? .vault` — the context of the visible chat.
    pub chat_context: State<ChatContext>,
    /// The chat was opened once (it then stays mounted at opacity 0 so streaming continues).
    pub chat_opened: State<bool>,
}

impl Default for Router {
    fn default() -> Self {
        Router {
            view: State::new(AppView::Editor),
            selected: State::new(None),
            sidebar_open: State::new(true),
            search_open: State::new(false),
            settings_tab: State::new(SettingsTab::General),
            chat_context: State::new(ChatContext::Vault),
            chat_opened: State::new(false),
        }
    }
}

/// `chatKey(for:)` — one chat per context key.
pub fn chat_key(ctx: &ChatContext) -> String {
    sage_core::tasks::AITaskKey::chat(ctx.clone()).raw()
}

/// The nav row «Chat with Sage» is active for vault/selection chats (`chatIsVaultLevel`).
pub fn chat_is_vault_level(ctx: &ChatContext) -> bool {
    matches!(ctx, ChatContext::Vault | ChatContext::Selection { .. })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_tab_round_trip() {
        for t in SettingsTab::ALL {
            assert_eq!(SettingsTab::from_raw(t.raw()), Some(t));
        }
        assert_eq!(SettingsTab::from_raw("mcp"), None);
    }

    #[test]
    fn chat_keys_follow_1x_scheme() {
        assert_eq!(chat_key(&ChatContext::Vault), "vault");
        assert_eq!(chat_key(&ChatContext::File { name: "a.md".into(), path: "/v/a.md".into() }), "file:/v/a.md");
        assert!(chat_is_vault_level(&ChatContext::Selection { file_name: "a.md".into() }));
        assert!(!chat_is_vault_level(&ChatContext::Folder { name: "F".into(), file_count: 1, path: "/v/F".into() }));
    }
}

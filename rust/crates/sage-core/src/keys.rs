//! Every defaults key Sage reads or writes — the only place key strings appear (ARCHITECTURE.md §7,
//! specs/03 §6.1). 1.1.0 keys keep their names, CF types and "missing ≠ false" defaults; 2.0 keys are
//! additive (1.1.0 ignores them on downgrade). Typed access: [`crate::settings`].

// ── 1.1.0 (SettingsStore.swift, ThemeManager.swift, LocaleManager.swift, RootView/EditorView/SettingsView,
//    FreshInstallGuard.swift, SecretStore.swift) ────────────────────────────────────────────────────────

/// Bool, absent = false. `SettingsStore.swift:10`.
pub const ONBOARDED: &str = "sage.onboarded";
/// Data: plain (non-security-scoped) NSURL bookmark of the vault. `:11`.
pub const VAULT_BOOKMARK: &str = "sage.vault.bookmark";
/// String (`url.path`), absent = "". `:12`.
pub const VAULT_PATH: &str = "sage.vault.path";
/// String, local LLM catalog id. `:13`.
pub const MODEL_LLM: &str = "sage.model.llm";
/// String?, Whisper id (absent reads as "base" in 1.1.0). Obsolete in 2.0: removed by migration M3. `:14`.
pub const MODEL_WHISPER: &str = "sage.model.whisper";
/// Double, absent = 0.7. `:15`.
pub const AI_TEMP: &str = "sage.ai.temp";
/// Bool, absent = **true** (launch at login). `:16-21`.
pub const GEN_LAUNCH: &str = "sage.gen.launch";
/// Bool, absent = true (spell check). `:22`.
pub const GEN_SPELL: &str = "sage.gen.spell";
/// String `name|modified`, absent = name. `:24`.
pub const SIDEBAR_SORT: &str = "sage.sidebar.sort";
/// Bool, absent = true. `:29`.
pub const GIT_AUTOSYNC: &str = "sage.git.autosync";
/// String?, cache of the current vault's origin URL. `:30`.
pub const GIT_REMOTE: &str = "sage.git.remote";
/// String `onChange|every5min|hourly|manual`, absent = onChange. `:31-33`.
pub const GIT_FREQ: &str = "sage.git.freq";
/// Bool, absent = **true** (OTA auto download). `:35`.
pub const UPDATE_AUTO: &str = "sage.update.auto";
/// **Date** (CFDate), absent = never checked. `:37`.
pub const UPDATE_LASTCHECK: &str = "sage.update.lastcheck";
/// String?, version of the staged OTA update. `:39`.
pub const UPDATE_PENDING_VERSION: &str = "sage.update.pending.version";
/// String?, path of the staged `.app`. `:41`.
pub const UPDATE_PENDING_PATH: &str = "sage.update.pending.path";
/// String, DeepSeek model id ("" = cloud off in 1.1.0). `:43`.
pub const DEEPSEEK_MODEL: &str = "sage.deepseek.model";
/// String?, version whose What's New was shown. `:45`.
pub const WHATSNEW_VERSION: &str = "sage.whatsnew.version";
/// String `dark|light|auto`, absent = auto. `ThemeManager.swift:16`.
pub const THEME_MODE: &str = "sage.theme.mode";
/// String accent preset id, absent/unknown = green. `ThemeManager.swift:17`.
pub const THEME_ACCENT: &str = "sage.theme.accent";
/// String `ru|en` (1.x could also store the dropped Chinese value; migration M2 maps it to `en`).
/// Absent = system language. `LocaleManager.swift:10`.
pub const LANGUAGE: &str = "sage.language";
/// Double, absent = 246. `RootView.swift:57` (@AppStorage).
pub const SIDEBAR_WIDTH: &str = "sage.sidebarWidth";
/// Double, absent = 210. `EditorView.swift:11`.
pub const OUTLINE_WIDTH: &str = "sage.outlineWidth";
/// Double, absent = 210. `SettingsView.swift:11` (kept only if the redesigned Settings has a resizable nav).
pub const SETTINGS_NAV_WIDTH: &str = "sage.settingsNavWidth";
/// String, CFBundleVersion of the last launch (written every launch, never read by 1.1.0). `FreshInstallGuard.swift:10`.
pub const BUILD: &str = "sage.build";
/// Prefix of the Bool tombstone `sage.secret.deleted.<account>` (blocks legacy keychain re-migration).
/// `SecretStore.swift:69-71`.
pub const SECRET_TOMBSTONE_PREFIX: &str = "sage.secret.deleted.";

// ── 2.0 additions (ARCHITECTURE.md §7) ──────────────────────────────────────────────────────────────

/// String `local|deepseek|glm`; absent = 1.1.0 resolution (DeepSeek iff key + model). Written only on a user switch.
pub const AI_ENGINE: &str = "sage.ai.engine";
/// String, GLM model id ("" = auto).
pub const GLM_MODEL: &str = "sage.glm.model";
/// String, "" = Global (api.z.ai), `cn` = BigModel.
pub const GLM_REGION: &str = "sage.glm.region";
/// Bool, absent = false («Думать дольше»).
pub const AI_THINK_LONGER: &str = "sage.ai.thinkLonger";
/// Bool, absent = false (chat rail open).
pub const CHAT_RAIL_OPEN: &str = "sage.chat.railOpen";
/// Bool, absent = false (editor outline panel).
pub const OUTLINE_OPEN: &str = "sage.outline.open";
/// [String], search palette recents (logic in `sage_vault::search::recents`).
pub const SEARCH_RECENTS: &str = "sage.search.recents";
/// String `tinyasr-en-ru-uk|gigaam-v3-rnnt|off`; absent = `sage_speech` default id.
pub const SPEECH_MODEL: &str = "sage.speech.model";
/// String `interface|auto|en|ru|uk`, absent = interface.
pub const SPEECH_LANGUAGE: &str = "sage.speech.language";
/// Bool, migration M3 done.
pub const SPEECH_WHISPER_REMOVED: &str = "sage.speech.whisperRemoved";
/// Bool, migration M2 done (Chinese UI language mapped to English).
pub const CHINESE_REMOVED: &str = "sage.chineseRemoved";
/// Bool, first-run login-item registration done (migration M8).
pub const GEN_LAUNCH_DEFAULTED: &str = "sage.gen.launchDefaulted";
/// Bool, true = the one-time «old chats couldn't be imported» toast is pending (migration M6 sets
/// it, the shell clears it when shown).
pub const CHATS_IMPORT_NOTICE: &str = "sage.chats.importNotice";

/// Every fixed key above (tombstones are per account and not listed).
pub const ALL: &[&str] = &[
    ONBOARDED,
    VAULT_BOOKMARK,
    VAULT_PATH,
    MODEL_LLM,
    MODEL_WHISPER,
    AI_TEMP,
    GEN_LAUNCH,
    GEN_SPELL,
    SIDEBAR_SORT,
    GIT_AUTOSYNC,
    GIT_REMOTE,
    GIT_FREQ,
    UPDATE_AUTO,
    UPDATE_LASTCHECK,
    UPDATE_PENDING_VERSION,
    UPDATE_PENDING_PATH,
    DEEPSEEK_MODEL,
    WHATSNEW_VERSION,
    THEME_MODE,
    THEME_ACCENT,
    LANGUAGE,
    SIDEBAR_WIDTH,
    OUTLINE_WIDTH,
    SETTINGS_NAV_WIDTH,
    BUILD,
    AI_ENGINE,
    GLM_MODEL,
    GLM_REGION,
    AI_THINK_LONGER,
    CHAT_RAIL_OPEN,
    OUTLINE_OPEN,
    SEARCH_RECENTS,
    SPEECH_MODEL,
    SPEECH_LANGUAGE,
    SPEECH_WHISPER_REMOVED,
    CHINESE_REMOVED,
    GEN_LAUNCH_DEFAULTED,
    CHATS_IMPORT_NOTICE,
];

/// Tombstone key of a secret account: `sage.secret.deleted.<account>`.
pub fn secret_tombstone(account: &str) -> String {
    format!("{SECRET_TOMBSTONE_PREFIX}{account}")
}

/// Values stored under the keys above.
pub mod values {
    /// `sage.model.llm` default for a fresh 2.0 install (`sage_ai::models::catalog::DEFAULT_ID`).
    pub const LLM_DEFAULT_2_0: &str = "qwen3.5-4b";
    /// `sage.model.llm` default of 1.1.0 (`ModelCatalog.defaultLLM`) — what an onboarded 1.x user without a
    /// stored value was running (migration M5).
    pub const LLM_DEFAULT_1X: &str = "qwen3-4b-2507";
    /// `sage.ai.temp` default.
    pub const AI_TEMP_DEFAULT: f64 = 0.7;
    /// `sage.sidebarWidth` default.
    pub const SIDEBAR_WIDTH_DEFAULT: f64 = 246.0;
    /// `sage.outlineWidth` default.
    pub const OUTLINE_WIDTH_DEFAULT: f64 = 210.0;
    /// `sage.settingsNavWidth` default.
    pub const SETTINGS_NAV_WIDTH_DEFAULT: f64 = 210.0;
    /// `sage.ai.engine` values.
    pub const ENGINE_LOCAL: &str = "local";
    pub const ENGINE_DEEPSEEK: &str = "deepseek";
    pub const ENGINE_GLM: &str = "glm";
    /// `sage.glm.region` value for BigModel (open.bigmodel.cn); "" = Global.
    pub const GLM_REGION_CN: &str = "cn";
    /// `sage.speech.model` value for "voice input off".
    pub const SPEECH_MODEL_OFF: &str = "off";
    /// `sage.speech.language` values.
    pub const SPEECH_LANGUAGE_INTERFACE: &str = "interface";
}

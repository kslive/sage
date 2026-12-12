//! Typed settings over `kit_platform::prefs` (`SettingsStore.swift` + the theme/language/width keys of
//! other 1.1.0 files, plus the 2.0 additions). Rules (specs/03 §6.1, ARCHITECTURE.md §7):
//! - same key names, CF types and defaults as 1.1.0; "missing ≠ false" (`sage.gen.launch`, `sage.update.auto`, …);
//! - `sage.update.lastcheck` stays a CFDate, Bools stay CFBoolean (a downgrade to 1.1.0 must read them);
//! - optional values are removed on `None` (Swift `set(nil, forKey:)`).
//!
//! [`Settings`] is the app's domain (`prefs::standard()`, i.e. the identity's bundle id or the
//! `SAGE_DEFAULTS_SUITE` override); [`SettingsOn`] is the same API over any [`Defaults`] (migrations,
//! tests on scratch suites). Every setter notifies [`subscribe`]rs of its key (no KVO).

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

use kit_platform::prefs::{self, Defaults};

use crate::git::GitSyncFrequency;
use crate::keys::{self, values};
use crate::localization::{self, AppLanguage};
use crate::sidebar_prefs::SidebarSort;
use crate::theme::{AccentPreset, AppTheme};

/// The app's settings (zero-sized; derefs to [`SettingsOn`] over `prefs::standard()`).
/// Usage: `Settings.onboarded()`, `Settings.set_vault(path)`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Settings;

impl Deref for Settings {
    type Target = SettingsOn<'static>;
    fn deref(&self) -> &SettingsOn<'static> {
        static STANDARD: LazyLock<SettingsOn<'static>> =
            LazyLock::new(|| SettingsOn::new(prefs::standard()));
        &STANDARD
    }
}

/// Typed accessors over one defaults domain.
#[derive(Clone, Copy)]
pub struct SettingsOn<'a> {
    d: &'a Defaults,
}

type Callback = Arc<dyn Fn() + Send + Sync>;

static SUBSCRIBERS: Mutex<Vec<(u64, &'static str, Callback)>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Live subscription; dropping it unsubscribes.
#[must_use = "dropping the subscription unsubscribes immediately"]
pub struct Subscription(u64);

impl Drop for Subscription {
    fn drop(&mut self) {
        SUBSCRIBERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(id, _, _)| *id != self.0);
    }
}

/// Calls `f` (on the writing thread) after every write of `key` through a settings setter.
pub fn subscribe(key: &'static str, f: Arc<dyn Fn() + Send + Sync>) -> Subscription {
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    SUBSCRIBERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((id, key, f));
    Subscription(id)
}

fn notify(key: &str) {
    let callbacks: Vec<Callback> = SUBSCRIBERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, k, _)| *k == key)
        .map(|(_, _, f)| f.clone())
        .collect();
    for f in callbacks {
        f();
    }
}

impl<'a> SettingsOn<'a> {
    pub fn new(d: &'a Defaults) -> Self {
        SettingsOn { d }
    }

    /// The underlying domain (migrations use it for raw reads/removals of obsolete keys).
    pub fn defaults(&self) -> &'a Defaults {
        self.d
    }

    // ── write helpers (each notifies) ────────────────────────────────────────────────────────────
    fn put_bool(&self, key: &'static str, v: bool) {
        self.d.set_bool(key, v);
        notify(key);
    }
    fn put_f64(&self, key: &'static str, v: f64) {
        self.d.set_f64(key, v);
        notify(key);
    }
    fn put_string(&self, key: &'static str, v: &str) {
        self.d.set_string(key, v);
        notify(key);
    }
    fn put_opt_string(&self, key: &'static str, v: Option<&str>) {
        match v {
            Some(s) => self.d.set_string(key, s),
            None => self.d.remove(key),
        }
        notify(key);
    }
    fn delete(&self, key: &'static str) {
        self.d.remove(key);
        notify(key);
    }

    // ── 1.1.0 keys ───────────────────────────────────────────────────────────────────────────────

    /// `sage.onboarded` (absent = false).
    pub fn onboarded(&self) -> bool {
        self.d.bool(keys::ONBOARDED).unwrap_or(false)
    }
    pub fn set_onboarded(&self, v: bool) {
        self.put_bool(keys::ONBOARDED, v);
    }

    /// `sage.vault.bookmark` (plain bookmark data).
    pub fn vault_bookmark(&self) -> Option<Vec<u8>> {
        self.d.data(keys::VAULT_BOOKMARK)
    }

    /// `sage.vault.path`; `None` when absent or "" (1.1.0 default "").
    pub fn vault_path(&self) -> Option<PathBuf> {
        self.d
            .string(keys::VAULT_PATH)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    /// `setVault(url:)`: plain bookmark (removed when it can't be created, like `try?` → nil) + path.
    pub fn set_vault(&self, path: &Path) {
        match crate::foundation::bookmark(path) {
            Some(data) => self.d.set_data(keys::VAULT_BOOKMARK, &data),
            None => self.d.remove(keys::VAULT_BOOKMARK),
        }
        notify(keys::VAULT_BOOKMARK);
        self.put_string(keys::VAULT_PATH, &path.to_string_lossy());
    }

    /// `resolveVaultURL()`: the bookmark first (stale bookmarks still resolve), then the stored path.
    pub fn resolve_vault(&self) -> Option<PathBuf> {
        if let Some(data) = self.vault_bookmark()
            && let Some(p) = crate::foundation::resolve_bookmark(&data)
        {
            return Some(p);
        }
        self.vault_path()
    }

    /// Raw `sage.model.llm` (absent matters for migration M5).
    pub fn llm_model_stored(&self) -> Option<String> {
        self.d.string(keys::MODEL_LLM)
    }

    /// Active local LLM id: the stored value; absent → `qwen3-4b-2507` for onboarded 1.x users (what
    /// 1.1.0 ran), `qwen3.5-4b` for a fresh 2.0 install. Onboarding must store the user's pick.
    pub fn llm_model(&self) -> String {
        self.llm_model_stored().unwrap_or_else(|| {
            if self.onboarded() {
                values::LLM_DEFAULT_1X
            } else {
                values::LLM_DEFAULT_2_0
            }
            .to_owned()
        })
    }
    pub fn set_llm_model(&self, id: &str) {
        self.put_string(keys::MODEL_LLM, id);
    }

    /// Raw obsolete `sage.model.whisper` (read by migration M3 only).
    pub fn whisper_model_legacy(&self) -> Option<String> {
        self.d.string(keys::MODEL_WHISPER)
    }
    /// Removes `sage.model.whisper` (migration M3).
    pub fn remove_whisper_model_legacy(&self) {
        self.delete(keys::MODEL_WHISPER);
    }

    /// `sage.ai.temp` (absent = 0.7).
    pub fn ai_temp(&self) -> f64 {
        self.d.f64(keys::AI_TEMP).unwrap_or(values::AI_TEMP_DEFAULT)
    }
    pub fn set_ai_temp(&self, v: f64) {
        self.put_f64(keys::AI_TEMP, v);
    }

    /// `sage.gen.launch` (absent = **true**).
    pub fn launch_at_login(&self) -> bool {
        self.d.bool(keys::GEN_LAUNCH).unwrap_or(true)
    }
    /// Stored value only (`None` = never set; migration M8 decides the first registration).
    pub fn launch_at_login_stored(&self) -> Option<bool> {
        self.d.bool(keys::GEN_LAUNCH)
    }
    pub fn set_launch_at_login(&self, v: bool) {
        self.put_bool(keys::GEN_LAUNCH, v);
    }

    /// `sage.gen.spell` (absent = true).
    pub fn spellcheck(&self) -> bool {
        self.d.bool(keys::GEN_SPELL).unwrap_or(true)
    }
    pub fn set_spellcheck(&self, v: bool) {
        self.put_bool(keys::GEN_SPELL, v);
    }

    /// `sage.sidebar.sort` (absent/unknown = name).
    pub fn sidebar_sort(&self) -> SidebarSort {
        self.d
            .string(keys::SIDEBAR_SORT)
            .and_then(|s| SidebarSort::from_raw(&s))
            .unwrap_or_default()
    }
    pub fn set_sidebar_sort(&self, v: SidebarSort) {
        self.put_string(keys::SIDEBAR_SORT, v.raw());
    }

    /// `sage.git.autosync` (absent = true).
    pub fn git_autosync(&self) -> bool {
        self.d.bool(keys::GIT_AUTOSYNC).unwrap_or(true)
    }
    pub fn set_git_autosync(&self, v: bool) {
        self.put_bool(keys::GIT_AUTOSYNC, v);
    }

    /// `sage.git.remote`.
    pub fn git_remote(&self) -> Option<String> {
        self.d.string(keys::GIT_REMOTE)
    }
    pub fn set_git_remote(&self, v: Option<&str>) {
        self.put_opt_string(keys::GIT_REMOTE, v);
    }

    /// `sage.git.freq` (absent/unknown = onChange).
    pub fn git_freq(&self) -> GitSyncFrequency {
        self.d
            .string(keys::GIT_FREQ)
            .and_then(|s| GitSyncFrequency::from_raw(&s))
            .unwrap_or_default()
    }
    pub fn set_git_freq(&self, v: GitSyncFrequency) {
        self.put_string(keys::GIT_FREQ, v.raw());
    }

    /// `sage.update.auto` (absent = **true**).
    pub fn update_auto(&self) -> bool {
        self.d.bool(keys::UPDATE_AUTO).unwrap_or(true)
    }
    pub fn set_update_auto(&self, v: bool) {
        self.put_bool(keys::UPDATE_AUTO, v);
    }

    /// `sage.update.lastcheck` (CFDate).
    pub fn update_last_check(&self) -> Option<SystemTime> {
        self.d.date(keys::UPDATE_LASTCHECK)
    }
    pub fn set_update_last_check(&self, v: Option<SystemTime>) {
        match v {
            Some(t) => self.d.set_date(keys::UPDATE_LASTCHECK, t),
            None => self.d.remove(keys::UPDATE_LASTCHECK),
        }
        notify(keys::UPDATE_LASTCHECK);
    }

    /// `sage.update.pending.version`.
    pub fn update_pending_version(&self) -> Option<String> {
        self.d.string(keys::UPDATE_PENDING_VERSION)
    }
    pub fn set_update_pending_version(&self, v: Option<&str>) {
        self.put_opt_string(keys::UPDATE_PENDING_VERSION, v);
    }

    /// `sage.update.pending.path`.
    pub fn update_pending_path(&self) -> Option<String> {
        self.d.string(keys::UPDATE_PENDING_PATH)
    }
    pub fn set_update_pending_path(&self, v: Option<&str>) {
        self.put_opt_string(keys::UPDATE_PENDING_PATH, v);
    }

    /// `sage.deepseek.model` (absent = "").
    pub fn deepseek_model(&self) -> String {
        self.d.string(keys::DEEPSEEK_MODEL).unwrap_or_default()
    }
    pub fn set_deepseek_model(&self, v: &str) {
        self.put_string(keys::DEEPSEEK_MODEL, v);
    }

    /// `sage.whatsnew.version`.
    pub fn whats_new_version(&self) -> Option<String> {
        self.d.string(keys::WHATSNEW_VERSION)
    }
    pub fn set_whats_new_version(&self, v: Option<&str>) {
        self.put_opt_string(keys::WHATSNEW_VERSION, v);
    }

    /// `sage.theme.mode` (absent/unknown = auto).
    pub fn theme_mode(&self) -> AppTheme {
        self.d
            .string(keys::THEME_MODE)
            .and_then(|s| AppTheme::from_raw(&s))
            .unwrap_or_default()
    }
    pub fn set_theme_mode(&self, v: AppTheme) {
        self.put_string(keys::THEME_MODE, v.raw());
    }

    /// `sage.theme.accent` (absent/unknown = green).
    pub fn theme_accent(&self) -> AccentPreset {
        self.d
            .string(keys::THEME_ACCENT)
            .map(|s| AccentPreset::preset(&s))
            .unwrap_or(AccentPreset::GREEN)
    }
    pub fn set_theme_accent(&self, v: &AccentPreset) {
        self.put_string(keys::THEME_ACCENT, v.id);
    }

    /// Raw `sage.language` (migration M2 reads the dropped Chinese value through this).
    pub fn language_stored(&self) -> Option<String> {
        self.d.string(keys::LANGUAGE)
    }

    /// UI language (`LocaleManager.init`): stored ru/en, else the system's preferred languages.
    pub fn language(&self) -> AppLanguage {
        self.language_stored()
            .and_then(|s| AppLanguage::from_raw(&s))
            .unwrap_or_else(AppLanguage::system)
    }

    /// `LocaleManager.setLanguage`: persists and switches [`localization::t`].
    pub fn set_language(&self, l: AppLanguage) {
        self.d.set_string(keys::LANGUAGE, l.raw());
        localization::set_language(l);
        notify(keys::LANGUAGE);
    }

    /// `sage.sidebarWidth` (absent = 246).
    pub fn sidebar_width(&self) -> f64 {
        self.d
            .f64(keys::SIDEBAR_WIDTH)
            .unwrap_or(values::SIDEBAR_WIDTH_DEFAULT)
    }
    pub fn set_sidebar_width(&self, v: f64) {
        self.put_f64(keys::SIDEBAR_WIDTH, v);
    }

    /// `sage.outlineWidth` (absent = 210).
    pub fn outline_width(&self) -> f64 {
        self.d
            .f64(keys::OUTLINE_WIDTH)
            .unwrap_or(values::OUTLINE_WIDTH_DEFAULT)
    }
    pub fn set_outline_width(&self, v: f64) {
        self.put_f64(keys::OUTLINE_WIDTH, v);
    }

    /// `sage.settingsNavWidth` (absent = 210).
    pub fn settings_nav_width(&self) -> f64 {
        self.d
            .f64(keys::SETTINGS_NAV_WIDTH)
            .unwrap_or(values::SETTINGS_NAV_WIDTH_DEFAULT)
    }
    pub fn set_settings_nav_width(&self, v: f64) {
        self.put_f64(keys::SETTINGS_NAV_WIDTH, v);
    }

    /// `sage.build` (CFBundleVersion of the last launch).
    pub fn build(&self) -> Option<String> {
        self.d.string(keys::BUILD)
    }
    pub fn set_build(&self, v: &str) {
        self.put_string(keys::BUILD, v);
    }

    // ── 2.0 keys ─────────────────────────────────────────────────────────────────────────────────

    /// Raw `sage.ai.engine` (`local|deepseek|glm`; absent = 1.1.0 resolution in `sage_ai::engine`).
    pub fn ai_engine(&self) -> Option<String> {
        self.d.string(keys::AI_ENGINE)
    }
    pub fn set_ai_engine(&self, v: &str) {
        self.put_string(keys::AI_ENGINE, v);
    }

    /// `sage.glm.model` ("" = auto).
    pub fn glm_model(&self) -> String {
        self.d.string(keys::GLM_MODEL).unwrap_or_default()
    }
    pub fn set_glm_model(&self, v: &str) {
        self.put_string(keys::GLM_MODEL, v);
    }

    /// `sage.glm.region` ("" = Global, `cn` = BigModel).
    pub fn glm_region(&self) -> String {
        self.d.string(keys::GLM_REGION).unwrap_or_default()
    }
    pub fn set_glm_region(&self, v: &str) {
        self.put_string(keys::GLM_REGION, v);
    }

    /// `sage.ai.thinkLonger` (absent = false).
    pub fn think_longer(&self) -> bool {
        self.d.bool(keys::AI_THINK_LONGER).unwrap_or(false)
    }
    pub fn set_think_longer(&self, v: bool) {
        self.put_bool(keys::AI_THINK_LONGER, v);
    }

    /// `sage.chat.railOpen` (absent = false).
    pub fn chat_rail_open(&self) -> bool {
        self.d.bool(keys::CHAT_RAIL_OPEN).unwrap_or(false)
    }
    pub fn set_chat_rail_open(&self, v: bool) {
        self.put_bool(keys::CHAT_RAIL_OPEN, v);
    }

    /// `sage.outline.open` (absent = false).
    pub fn outline_open(&self) -> bool {
        self.d.bool(keys::OUTLINE_OPEN).unwrap_or(false)
    }
    pub fn set_outline_open(&self, v: bool) {
        self.put_bool(keys::OUTLINE_OPEN, v);
    }

    /// `sage.search.recents` ([String] as stored; ordering/limits are `sage_vault::search::recents`).
    pub fn search_recents(&self) -> Vec<String> {
        self.d.strings(keys::SEARCH_RECENTS).unwrap_or_default()
    }
    pub fn set_search_recents(&self, v: &[String]) {
        self.d.set_strings(keys::SEARCH_RECENTS, v);
        notify(keys::SEARCH_RECENTS);
    }

    /// Raw `sage.speech.model` (absent = `sage_speech` default id).
    pub fn speech_model(&self) -> Option<String> {
        self.d.string(keys::SPEECH_MODEL)
    }
    pub fn set_speech_model(&self, v: &str) {
        self.put_string(keys::SPEECH_MODEL, v);
    }

    /// `sage.speech.language` (absent = `interface`).
    pub fn speech_language(&self) -> String {
        self.d
            .string(keys::SPEECH_LANGUAGE)
            .unwrap_or_else(|| values::SPEECH_LANGUAGE_INTERFACE.to_owned())
    }
    pub fn set_speech_language(&self, v: &str) {
        self.put_string(keys::SPEECH_LANGUAGE, v);
    }

    /// `sage.speech.whisperRemoved` (migration M3 guard).
    pub fn whisper_removed(&self) -> bool {
        self.d.bool(keys::SPEECH_WHISPER_REMOVED).unwrap_or(false)
    }
    pub fn set_whisper_removed(&self, v: bool) {
        self.put_bool(keys::SPEECH_WHISPER_REMOVED, v);
    }

    /// `sage.chineseRemoved` (migration M2 guard).
    pub fn chinese_removed(&self) -> bool {
        self.d.bool(keys::CHINESE_REMOVED).unwrap_or(false)
    }
    pub fn set_chinese_removed(&self, v: bool) {
        self.put_bool(keys::CHINESE_REMOVED, v);
    }

    /// `sage.gen.launchDefaulted` (migration M8 guard).
    pub fn launch_defaulted(&self) -> bool {
        self.d.bool(keys::GEN_LAUNCH_DEFAULTED).unwrap_or(false)
    }
    pub fn set_launch_defaulted(&self, v: bool) {
        self.put_bool(keys::GEN_LAUNCH_DEFAULTED, v);
    }

    /// `sage.chats.importNotice`: the «old chats couldn't be imported» toast is pending (M6).
    pub fn chats_import_notice(&self) -> bool {
        self.d.bool(keys::CHATS_IMPORT_NOTICE).unwrap_or(false)
    }
    pub fn set_chats_import_notice(&self, v: bool) {
        self.put_bool(keys::CHATS_IMPORT_NOTICE, v);
    }
}

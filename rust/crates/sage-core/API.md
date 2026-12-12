# sage-core API

Pure Sage logic, no AppKit (Foundation only where Swift's exact output depends on it). Owner: SageCore (W02).
Contract: `docs/rust-port/ARCHITECTURE.md` §6.1, §7. Everything is `Send + Sync`-safe; nothing touches the main thread.

```rust
pub const APP_NAME: &str = "Sage"; pub const APP_VERSION: &str /* CARGO_PKG_VERSION = "2.0.0" */; pub const UPDATES_REPO: &str = "kslive/sage";
```

## keys — every defaults key (the only place key strings appear)
`keys::{ONBOARDED, VAULT_BOOKMARK, VAULT_PATH, MODEL_LLM, MODEL_WHISPER, AI_TEMP, GEN_LAUNCH, GEN_SPELL, SIDEBAR_SORT,
GIT_AUTOSYNC, GIT_REMOTE, GIT_FREQ, UPDATE_AUTO, UPDATE_LASTCHECK, UPDATE_PENDING_VERSION, UPDATE_PENDING_PATH,
DEEPSEEK_MODEL, WHATSNEW_VERSION, THEME_MODE, THEME_ACCENT, LANGUAGE, SIDEBAR_WIDTH, OUTLINE_WIDTH, SETTINGS_NAV_WIDTH,
BUILD, SECRET_TOMBSTONE_PREFIX}` (1.1.0) and `{AI_ENGINE, GLM_MODEL, GLM_REGION, AI_THINK_LONGER, CHAT_RAIL_OPEN,
OUTLINE_OPEN, SEARCH_RECENTS, SPEECH_MODEL, SPEECH_LANGUAGE, SPEECH_WHISPER_REMOVED, CHINESE_REMOVED,
GEN_LAUNCH_DEFAULTED}` (2.0); `keys::ALL`; `keys::secret_tombstone(account)`;
`keys::values::{LLM_DEFAULT_2_0 = "qwen3.5-4b", LLM_DEFAULT_1X = "qwen3-4b-2507", AI_TEMP_DEFAULT, *_WIDTH_DEFAULT,
ENGINE_LOCAL|DEEPSEEK|GLM, GLM_REGION_CN, SPEECH_MODEL_OFF, SPEECH_LANGUAGE_INTERFACE}`.

## settings — typed prefs over `kit_platform::prefs` (exact CF types; missing ≠ false; `None` removes)
```rust
pub struct Settings;                       // ZST, derefs to SettingsOn<'static> over prefs::standard()
pub struct SettingsOn<'a>;                 // same API over any &Defaults (migrations, tests)
impl SettingsOn<'_> {
    pub fn new(d: &Defaults) -> Self; pub fn defaults(&self) -> &Defaults;
    onboarded/set_onboarded, vault_bookmark, vault_path() -> Option<PathBuf> /*"" = None*/, set_vault(&Path) /*plain NSURL bookmark + path*/,
    resolve_vault() /*bookmark first (stale ok), then path*/, llm_model_stored, llm_model() /*stored ?? (onboarded ? 1.x : 2.0 default)*/,
    set_llm_model, whisper_model_legacy, remove_whisper_model_legacy, ai_temp, launch_at_login (+_stored), spellcheck, sidebar_sort,
    git_autosync, git_remote(Option), git_freq, update_auto, update_last_check(Option<SystemTime>, CFDate), update_pending_version/path,
    deepseek_model, whats_new_version, theme_mode, theme_accent, language_stored, language() /*stored ru|en, else system*/,
    set_language(AppLanguage) /*persists + localization::set_language*/, sidebar_width, outline_width, settings_nav_width, build,
    ai_engine, glm_model, glm_region, think_longer, chat_rail_open, outline_open, search_recents/set_search_recents(&[String]),
    speech_model, speech_language, whisper_removed, chinese_removed, launch_defaulted   // each with set_*
}
pub fn subscribe(key: &'static str, f: Arc<dyn Fn() + Send + Sync>) -> Subscription;   // called after setters write `key`; drop = unsubscribe
```

## localization — generated en/ru tables (`gen/localization.py`)
```rust
pub enum AppLanguage { Ru, En }  // raw/from_raw, from_system(&[codes]), system(), locale_identifier, menu_label, native_name, english_name, flag, files_count(n)
pub enum Key { /* dotted Swift path → PascalCase, e.g. settings.languageSub → SettingsLanguageSub */ }
impl Key { pub const ALL; fn name(self) -> &'static str; fn is_draft(self) -> bool; fn from_name(&str) -> Option<Key>; }
pub fn t(key) -> &'static str; pub fn tr(lang, key) -> &'static str; pub fn language() -> AppLanguage; pub fn set_language(AppLanguage);
pub fn fill(template, &[(name, value)]) -> String;          // `{name}` placeholders
pub fn plural(key, n) -> String; pub fn plural_in(lang, key, n); pub fn plural_form(lang, n) -> usize;  // `one|other` / `one|few|many`
pub fn git_sync_toast(&GitSyncOutcome, lang) -> (&'static str /*icon*/, String, bool /*is_error*/);
pub const KEY_COUNT: usize;
```
Adding strings: slices send en/ru drafts to SageCore → `gen/strings.2_0.json` or `gen/strings.2_0.d/<slice>.json`
(`{"key","en","ru","status":"draft|approved","from","note"}`), then `python3 rust/crates/sage-core/gen/localization.py`.
The generator rejects duplicate keys, empty values, CJK text, malformed plurals and en/ru placeholder mismatches.

## markdown — `MarkdownService` (inline text = Markdown source; render with `kit_ui::Text::markdown_inline`)
```rust
pub enum MarkdownBlock { Heading{level: u8, text}, Paragraph(String), CheckItem{checked, text, source_line}, Bullet{text, depth},
    Numbered{index: i64, text}, Quote(String), Callout{kind, text}, Code{language: Option<String>, code}, Table{headers, rows}, Divider }
pub struct BlockId(pub String); pub struct Heading { id, level: u8, text, line }
pub fn render(&str) -> Vec<MarkdownBlock>; pub fn render_with_ids(&str) -> Vec<(BlockId, MarkdownBlock)>;  // ids stable across re-parse
pub fn outline(&str) -> Vec<Heading>; pub fn plain_text(&str) -> String; pub fn wrap_spaced_link_urls(&str) -> String;
impl MarkdownBlock { pub fn base_id(&self) -> String; }
```

## chat_model — 1.x `chats.json` wire types (import) + scope enum reused by 2.0 sessions
```rust
pub struct Swift2001Date(pub f64);  // from_system_time, now, to_system_time
pub enum ChatRole { User, Assistant }
pub struct ChatMessage { id: Uuid, role, text, created_at: Swift2001Date }        // ::new(role, text)
pub enum ChatContext { Vault, File{name, path}, Folder{name, file_count, path}, Selection{file_name} }  // icon_symbol, history_path(Option<&Path>)
pub struct ChatSession { id: Uuid, title, context, messages, updated_at: Swift2001Date, vault_path: Option<String> }  // ::new
pub fn decode_v1(&[u8]) -> Result<Vec<ChatSession>, serde_json::Error>; pub fn encode_v1(&[ChatSession]) -> Vec<u8>;
pub mod swift_uuid;   // serde `with` helper: uppercase out, any case in
pub enum HistoryBucket { Today, Yesterday, Earlier }  // ::of(date, now, tz: Option<&str>)
pub fn group_history(items, updated_at: Fn(&T) -> SystemTime, now, tz) -> Vec<(HistoryBucket, Vec<T>)>;
pub enum VoicePhase { Off, Permission, Listening, Transcribing }; pub fn voice_shows_orb_overlay(VoicePhase) -> bool;
```

## release_notes
`localized_section(body, AppLanguage) -> String`, `announcement(body, AppLanguage) -> String`, `strip_footer(body) -> String`.

## formatting
`file_size(i64)` (ByteCountFormatter MB/GB), `speed(bps, unit)`, `progress(done, total)`, `relative_time(date, now, lang)`,
`relative_or_just_now(date, now, just_now, lang)`, `should_check(last, now, interval)`, `elapsed_clock(i64)`,
`merge_voice_text(prefix, transcript)`, `date_context(now, tz)`, `git_commit_message(action, date, tz)`,
`without_md_extension`, `normalized_link_target`, `normalized_search_key`, `word_count`, `relative_path(path, root)`,
`crumb_segments(path, Option<root>)`, `join_standardized(base, target)`.

## sidebar_prefs
`SidebarSort { Name, Modified }` (raw/from_raw), `trait SidebarItem { sidebar_name, sidebar_is_folder, sidebar_modified }`,
`sorted_for_sidebar(items, sort) -> Vec<T>` (folders first, localized name / newest first), `FileNode { id, name, path,
is_directory, depth, children, modified_at }` (new/with_children/with_modified/flattened/md_count/sorted_children/effective_modified),
`sidebar_ancestor_folder_ids`, `sidebar_reserves_status_slot`, `sidebar_shows_hover_ask`, `AppView { Editor, Chat, Settings }`,
`sidebar_highlight_id(view, &ChatContext, Option<&str>) -> Option<&str>`.

## tasks — AITaskRegistry state (owned on main by the app model)
`AITaskPhase { Running, ReadyUnread, Error }`, `AITaskRoute { OpenChat(ChatContext), OpenInline{path}, OpenUpdates, RestartUpdate }`,
`AITaskKey { Chat(ChatContext), Inline{path} }` (`chat`, `inline`, `raw()` = `vault|file:<p>|folder:<p>|selection:<n>|inline:<p>`),
`AITaskEntry`, `ToastAction`, `AITaskRegistry { new, entries, started, finished, failed, mark_read, mark_read_raw, cancel, phase,
is_running, is_ready_unread, folder_has_unread, prune }`.

## theme
`AppTheme { Dark, Light, Auto }`, `AccentPreset { id, dark_hex, light_hex }` (GREEN/BLUE/SAND/PURPLE/CORAL, ALL, preset(id)),
`ThemeState { mode, accent }` (load, is_dark_resolved, preferred_dark, cycle).

## links
`LinkTarget { External(String), Note(PathBuf), NotFound }`, `resolve_note_link(href, vault, current_note: Option<&Path>)`
(file-system checks: call off main), `NoteResolver { tree, current }` (`resolve_note`, `find_node`, `direct_child`,
`find_note_containing`, `matching_notes`, `md_path`, `first_line`).

## git
`GitSyncFrequency { OnChange, Every5Min, Hourly, Manual }` (raw/from_raw, auto_interval_seconds, syncs_on_change, is_automatic),
`GitRepoInfo`, `GitCommit { hash, short_hash, subject, author, date }`, `GitSyncOutcome { Synced{pushed}, Conflict{file}, UpToDate,
NoRepo, UnrelatedHistories, Failed{reason} }`.

## inline_intent, think, text
`InlineApply { Edit, Answer }`, `inline_intent(prompt, has_selection)`, `is_pure_deletion(prompt)`; `ThinkStripper::push(&str) -> Option<String>`;
`text::{is_swift_whitespace, trim_ws, trim_ws_nl, removing_percent_encoding, localized_case_insensitive_compare, localized_case_insensitive_eq}`.

## secrets — Sage on kit-secrets
```rust
pub const DEEPSEEK_KEY_ACCOUNT, GLM_KEY_ACCOUNT, GIT_TOKEN_ACCOUNT, NO_IOREG_FALLBACK; pub fn git_token_account(vault_path) -> String;
pub fn config_for(&AppIdentity, dir) -> SecretStoreConfig;  // salt "<bundle>.secret-store.v1", keychain = bundle id (prod) / None (dev),
                                                            // percent_encoded_alphanumerics, tombstone "sage.secret.deleted."
pub fn install() -> bool;                                   // <app support>/Secrets, prefs::standard(), SystemKeychain
pub struct Secrets<'a>(pub &'a SecretStore);                // get, set ("" = delete), delete, non_empty
pub fn shared() -> Secrets<'static>; pub fn get/set/delete(...);
```

## test_support
`SAGE_TEST_IDENTITY` (suite env `SAGE_DEFAULTS_SUITE`, protects com.sage.app/.rs + Ember domains), `install_identity()`,
`ScratchSuite::new(tag)` (unique suite, cleaned on drop), `clear_suite(name, &Defaults)` (keys → `defaults delete` → unlink).

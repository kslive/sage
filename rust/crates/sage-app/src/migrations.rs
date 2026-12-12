//! First-launch migrations M1–M9 (ARCHITECTURE.md §8.3, specs/03 §5.12 + §6.6): run once per launch, in order,
//! before any UI reads state — every step is idempotent and guarded, so a 1.0.x/1.1.0 user (or a re-run after a
//! crash) ends in the same state. Blocking file I/O (M3 Whisper cleanup, M6 import): call off the main thread.
//!
//! | # | What | Guard |
//! |---|---|---|
//! | M1 | OTA hand-off: `pending.version == current` → clear pending keys; stale pending (path gone) → clear; self-heal `.bak/.new` next to the running bundle | always (cheap) |
//! | M2 | `sage.language = zh` → `en` (Chinese dropped) | `sage.chineseRemoved` |
//! | M3 | Whisper → TinyASR/GigaAM (`sage_speech::migration`) | `sage.speech.whisperRemoved` |
//! | M4 | engine: nothing written — `sage.ai.engine` absent keeps 1.1.0 resolution (`sage_ai::engine`) | — |
//! | M5 | LLM id: nothing written — stored Qwen3 ids stay valid, onboarded + absent reads `qwen3-4b-2507` (`SettingsOn::llm_model`); model dirs never deleted | — |
//! | M6 | `chats.json` → `chats/` import; `chats.json` never written | `chats/index.json` exists |
//! | M7 | secrets: legacy keychain → file on first read (prod only; tombstones honoured by kit-secrets) | per account |
//! | M8 | login item registered once unless `sage.gen.launch == false` | `sage.gen.launchDefaulted` |
//! | M9 | What's New plan (fresh install → mark; 1.x → built-in 2.0 showcase; 2.0.x → release notes) | `sage.whatsnew.version` |

use std::path::{Path, PathBuf};

use kit_updater::{UpdateLogic, WhatsNewPlan};
use sage_ai::sessions::{ImportReport, SessionStore, StoreError};
use sage_core::localization::AppLanguage;
use sage_core::secrets;
use sage_core::settings::SettingsOn;
use sage_speech::migration::M3Report;

/// `sage.language` value of the dropped Chinese UI (`AppLanguage.zh.rawValue` in 1.1.0).
pub const CHINESE_RAW: &str = "zh";
/// 1.x history file and the 2.0 store dir, both in `<Application Support>/<dir_name>`.
pub const CHATS_V1: &str = "chats.json";
pub const CHATS_DIR: &str = "chats";
pub const CHATS_INDEX: &str = "index.json";

/// What the migrations need; the app passes the real services, tests pass temp dirs/suites and fakes.
pub struct Context<'a> {
    pub settings: SettingsOn<'a>,
    /// `<Application Support>/<dir_name>` (`chats.json`, `chats/`, `Secrets/`, `models/`).
    pub app_support: PathBuf,
    /// `CFBundleShortVersionString` of this build.
    pub current_version: String,
    /// Resolved path of the running bundle (`Bundle.main.bundleURL.resolvingSymlinksInPath`); the self-heal runs
    /// only when it is a `.app`.
    pub bundle_path: String,
    /// The app's 2.0 chat store, opened on `<app_support>/chats`.
    pub sessions: &'a SessionStore,
    /// Starts a speech-model download (`SpeechService::download`); M3 calls it at most once.
    pub start_speech_download: &'a mut dyn FnMut(&'static str),
    /// Reads a secret through the app's store (file, else the one-time legacy keychain migration). Only presence
    /// is reported; values never leave the store.
    pub read_secret: &'a dyn Fn(&str) -> bool,
    /// Registers/unregisters the login item and returns the actual state (`kit_platform::login_item::set_enabled`).
    /// `None` = this build never registers (dev flavor, QA runs).
    pub login_item: Option<&'a dyn Fn(bool) -> bool>,
}

/// M1 outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct M1Report {
    /// The staged update was this version: it has been applied → pending keys cleared.
    pub applied: bool,
    /// Pending keys pointed at a staged app that no longer exists (or had no path) → cleared.
    pub stale: bool,
    /// `.bak/.new` repair ran next to the running bundle.
    pub self_heal_ran: bool,
}

/// M6 outcome.
#[derive(Debug)]
pub enum M6Outcome {
    /// `chats/index.json` already exists.
    AlreadyImported,
    Imported(ImportReport),
    /// `chats.json` could not be decoded: nothing imported, file kept, backup in `chats/`; show one toast.
    Undecodable(String),
    /// I/O failure; retried on the next launch (no index written).
    Failed(String),
}

/// M8 outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum M8Outcome {
    AlreadyDone,
    /// Registration attempted; the actual `SMAppService` state afterwards.
    Registered(bool),
    /// The user had turned launch-at-login off in 1.x: nothing registered.
    UserOff,
    /// This build never registers (dev flavor / QA).
    NotAllowed,
}

/// Everything `run_all` did, for the log and the shell (M6 toast, M9 What's New).
#[derive(Debug)]
pub struct Report {
    pub m1: M1Report,
    /// `Some(true)` = a Chinese UI language was mapped to English; `None` = guard already set.
    pub m2_chinese_mapped: Option<bool>,
    pub m3: M3Report,
    /// The local LLM id 2.0 resolves (M5; nothing written).
    pub m5_llm_model: String,
    pub m6: M6Outcome,
    /// Accounts read through the secret store (M7) and whether a value exists.
    pub m7_secrets: Vec<(String, bool)>,
    pub m8: M8Outcome,
    /// `Showcase` → the shell shows the built-in 2.0 What's New (W18) and writes `sage.whatsnew.version` on dismiss;
    /// `FetchNotes` → the updater service loads the release notes of this version.
    pub m9: WhatsNewPlan,
}

impl Report {
    /// Bytes M3 freed by deleting the Whisper models in THIS launch (What's New 2.0: «освобождено N МБ»);
    /// `None` = nothing was deleted (or M3 ran in an earlier launch) → the line is hidden.
    pub fn whisper_freed_bytes(&self) -> Option<u64> {
        (self.m3.ran && self.m3.removed_whisper_dir && self.m3.freed_bytes > 0).then_some(self.m3.freed_bytes)
    }
}

/// Runs M1–M9 in order.
pub fn run_all(ctx: &mut Context<'_>) -> Report {
    let log = kit_platform::log::Logger::new("migration");
    let m1 = m1_ota_handoff(ctx);
    let m2_chinese_mapped = m2_chinese(&ctx.settings);
    let m3 = sage_speech::migration::run_m3_with(&ctx.settings, &ctx.app_support, &mut *ctx.start_speech_download);
    // M4: deliberately nothing — `sage.ai.engine` is written only when the user switches engines.
    // M5: deliberately nothing — see `SettingsOn::llm_model`.
    let m5_llm_model = ctx.settings.llm_model();
    let m6 = m6_import_chats(ctx);
    let m7_secrets = m7_secrets(ctx);
    let m8 = m8_login_item(ctx);
    let m9 = m9_whats_new(&ctx.settings, &ctx.current_version);
    let report = Report { m1, m2_chinese_mapped, m3, m5_llm_model, m6, m7_secrets, m8, m9 };
    log.info(&format!(
        "migrations: m1 {:?} · m2 {:?} · m3 ran={} voice={} freed={}B · m6 {} · m7 {} accounts · m8 {:?} · m9 {:?}",
        report.m1,
        report.m2_chinese_mapped,
        report.m3.ran,
        report.m3.had_voice,
        report.m3.freed_bytes,
        match &report.m6 {
            M6Outcome::AlreadyImported => "already".to_owned(),
            M6Outcome::Imported(r) => format!("imported {}/{} (skipped {})", r.imported, r.total, r.skipped),
            M6Outcome::Undecodable(_) => "undecodable".to_owned(),
            M6Outcome::Failed(e) => format!("failed: {e}"),
        },
        report.m7_secrets.len(),
        report.m8,
        report.m9,
    ));
    report
}

/// M1 (specs/03 §5.12): the 1.x updater (or 2.x) staged `pending.version`; once that version runs, the keys go.
/// A pending path that vanished is dropped too (the 2.x updater honours it only if it exists). Then the
/// interrupted-swap repair of the 2.x helper.
pub fn m1_ota_handoff(ctx: &Context<'_>) -> M1Report {
    let s = &ctx.settings;
    let mut r = M1Report::default();
    let version = s.update_pending_version();
    let path = s.update_pending_path();
    if version.as_deref() == Some(ctx.current_version.as_str()) {
        r.applied = true;
    } else if version.is_some() || path.is_some() {
        r.stale = !path.as_deref().is_some_and(|p| Path::new(p).exists()) || version.is_none();
    }
    if r.applied || r.stale {
        s.set_update_pending_version(None);
        s.set_update_pending_path(None);
    }
    if ctx.bundle_path.ends_with(".app") {
        kit_updater::engine::self_heal_at(&ctx.bundle_path);
        r.self_heal_ran = true;
    }
    r
}

/// M2: the Chinese UI is gone in 2.0; a stored `zh` becomes English (decision). Other values are untouched.
pub fn m2_chinese(s: &SettingsOn<'_>) -> Option<bool> {
    if s.chinese_removed() {
        return None;
    }
    let mapped = s.language_stored().as_deref() == Some(CHINESE_RAW);
    if mapped {
        s.set_language(AppLanguage::En);
        // spec 04 §8 step 2: a former Chinese UI keeps auto-detected recognition unless a language was chosen.
        sage_speech::migration::pin_auto_language_for_former_chinese(s);
    }
    s.set_chinese_removed(true);
    Some(mapped)
}

/// M6: one-time import of the 1.x history (`SessionStore::import_v1` never writes `chats.json`). An
/// undecodable file leaves the shell's one toast pending (`sage.chats.importNotice`).
pub fn m6_import_chats(ctx: &Context<'_>) -> M6Outcome {
    if ctx.app_support.join(CHATS_DIR).join(CHATS_INDEX).exists() {
        return M6Outcome::AlreadyImported;
    }
    match ctx.sessions.import_v1(&ctx.app_support.join(CHATS_V1)) {
        Ok(r) => M6Outcome::Imported(r),
        Err(StoreError::Undecodable(e)) => {
            ctx.settings.set_chats_import_notice(true);
            M6Outcome::Undecodable(e)
        }
        Err(e) => M6Outcome::Failed(e.to_string()),
    }
}

/// Accounts a 1.x user may have (`SecretStore` callers in 1.1.0): DeepSeek key, the per-vault git token of the
/// current vault, the legacy global git token. GLM is new in 2.0 (no legacy item).
pub fn legacy_secret_accounts(s: &SettingsOn<'_>) -> Vec<String> {
    let mut out = vec![secrets::DEEPSEEK_KEY_ACCOUNT.to_owned()];
    if let Some(vault) = s.vault_path() {
        out.push(secrets::git_token_account(&vault.to_string_lossy()));
    }
    out.push(secrets::GIT_TOKEN_ACCOUNT.to_owned());
    out
}

/// M7: a read through the store converts a legacy keychain item into the encrypted file once (prod; the dev
/// store has no keychain service); tombstoned accounts are skipped by kit-secrets.
pub fn m7_secrets(ctx: &Context<'_>) -> Vec<(String, bool)> {
    legacy_secret_accounts(&ctx.settings)
        .into_iter()
        .map(|account| {
            let present = (ctx.read_secret)(&account);
            (account, present)
        })
        .collect()
}

/// M8: 1.x re-registered the login item at every launch while `sage.gen.launch` (default true) was on; 2.0
/// registers once and afterwards only the Settings toggle changes it (a user who unregistered in System
/// Settings is never overridden again).
pub fn m8_login_item(ctx: &Context<'_>) -> M8Outcome {
    let s = &ctx.settings;
    if s.launch_defaulted() {
        return M8Outcome::AlreadyDone;
    }
    let Some(set_enabled) = ctx.login_item else { return M8Outcome::NotAllowed };
    let outcome = if s.launch_at_login() { M8Outcome::Registered(set_enabled(true)) } else { M8Outcome::UserOff };
    s.set_launch_defaulted(true);
    outcome
}

/// M9: `UpdateLogic::whats_new_plan` over the Sage keys. A fresh install records the version right away (1.x did
/// it when onboarding completed); the other plans are carried out by the shell / updater service.
pub fn m9_whats_new(s: &SettingsOn<'_>, current: &str) -> WhatsNewPlan {
    let plan = UpdateLogic::whats_new_plan(s.onboarded(), s.whats_new_version().as_deref(), current);
    if plan == WhatsNewPlan::MarkAnnounced {
        s.set_whats_new_version(Some(current));
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use sage_core::keys;
    use sage_core::test_support::{ScratchSuite, install_identity};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Unique temp dir below the system temp dir (`*.noindex`), removed on drop.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> TempDir {
            static N: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!(
                "sage-migrations-{tag}-{}-{}.noindex",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Rig {
        suite: ScratchSuite,
        dir: TempDir,
        store: SessionStore,
        downloads: std::cell::RefCell<Vec<&'static str>>,
        registrations: std::cell::RefCell<Vec<bool>>,
        reads: std::cell::RefCell<Vec<String>>,
    }

    impl Rig {
        fn new(tag: &str) -> Rig {
            install_identity();
            let dir = TempDir::new(tag);
            let support = dir.0.join("AS");
            std::fs::create_dir_all(&support).unwrap();
            let store = SessionStore::open(&support.join(CHATS_DIR));
            Rig {
                suite: ScratchSuite::new(tag),
                dir,
                store,
                downloads: Default::default(),
                registrations: Default::default(),
                reads: Default::default(),
            }
        }

        fn support(&self) -> PathBuf {
            self.dir.0.join("AS")
        }

        fn settings(&self) -> SettingsOn<'_> {
            SettingsOn::new(self.suite.defaults())
        }

        fn run(&self, current: &str, bundle: &str, login_allowed: bool) -> Report {
            let support = self.support();
            let settings = SettingsOn::new(self.suite.defaults());
            let registrations = &self.registrations;
            let reads = &self.reads;
            let login = move |on: bool| {
                registrations.borrow_mut().push(on);
                on
            };
            let read = move |account: &str| {
                reads.borrow_mut().push(account.to_owned());
                account == secrets::DEEPSEEK_KEY_ACCOUNT
            };
            let downloads = &self.downloads;
            let mut start = |id: &'static str| downloads.borrow_mut().push(id);
            let mut ctx = Context {
                settings,
                app_support: support,
                current_version: current.to_owned(),
                bundle_path: bundle.to_owned(),
                sessions: &self.store,
                start_speech_download: &mut start,
                read_secret: &read,
                login_item: if login_allowed { Some(&login) } else { None },
            };
            run_all(&mut ctx)
        }
    }

    #[test]
    fn m1_clears_applied_and_stale_pending_keeps_live_one() {
        let rig = Rig::new("m1");
        let s = rig.settings();
        s.set_update_pending_version(Some("2.0.0"));
        s.set_update_pending_path(Some("/nonexistent/PendingUpdate/Sage.app"));
        let r = rig.run("2.0.0", "/tmp/not-a-bundle", false);
        assert_eq!(r.m1, M1Report { applied: true, stale: false, self_heal_ran: false });
        assert!(s.update_pending_version().is_none() && s.update_pending_path().is_none());

        // A newer staged update whose app exists survives (the updater offers ReadyToInstall).
        let staged = rig.dir.0.join("PendingUpdate/Sage.app");
        std::fs::create_dir_all(&staged).unwrap();
        s.set_update_pending_version(Some("2.0.1"));
        s.set_update_pending_path(Some(staged.to_str().unwrap()));
        assert_eq!(rig.run("2.0.0", "/tmp/x", false).m1, M1Report::default());
        assert_eq!(s.update_pending_version().as_deref(), Some("2.0.1"));

        // …and is dropped once its staged app is gone.
        std::fs::remove_dir_all(&staged).unwrap();
        assert!(rig.run("2.0.0", "/tmp/x", false).m1.stale);
        assert!(s.update_pending_version().is_none() && s.update_pending_path().is_none());
    }

    #[test]
    fn m1_self_heal_restores_interrupted_swap() {
        let rig = Rig::new("m1heal");
        let app = rig.dir.0.join("Applications/Sage.app");
        let bak = rig.dir.0.join("Applications/Sage.app.bak");
        std::fs::create_dir_all(bak.join("Contents")).unwrap();
        let r = rig.run("2.0.0", app.to_str().unwrap(), false);
        assert!(r.m1.self_heal_ran);
        assert!(app.join("Contents").is_dir() && !bak.exists(), ".bak restored as the bundle");
    }

    #[test]
    fn m2_maps_chinese_once_and_keeps_other_languages() {
        let rig = Rig::new("m2");
        let s = rig.settings();
        s.defaults().set_string(keys::LANGUAGE, "zh");
        assert_eq!(rig.run("2.0.0", "", false).m2_chinese_mapped, Some(true));
        assert_eq!(s.language_stored().as_deref(), Some("en"));
        assert_eq!(s.speech_language(), "auto", "former Chinese UI → auto recognition language");
        assert!(s.chinese_removed());
        // Guarded: a later `ru` choice is never touched again.
        s.set_language(AppLanguage::Ru);
        assert_eq!(rig.run("2.0.0", "", false).m2_chinese_mapped, None);
        assert_eq!(s.language_stored().as_deref(), Some("ru"));

        let rig = Rig::new("m2ru");
        rig.settings().defaults().set_string(keys::LANGUAGE, "ru");
        assert_eq!(rig.run("2.0.0", "", false).m2_chinese_mapped, Some(false));
        assert_eq!(rig.settings().language_stored().as_deref(), Some("ru"));
        let rig = Rig::new("m2none");
        assert_eq!(rig.run("2.0.0", "", false).m2_chinese_mapped, Some(false));
        assert!(rig.settings().language_stored().is_none(), "absent stays absent (system language)");
    }

    #[test]
    fn m3_runs_once_through_sage_speech() {
        let rig = Rig::new("m3");
        let s = rig.settings();
        s.defaults().set_string(keys::MODEL_WHISPER, "small");
        std::fs::create_dir_all(rig.support().join("models/whisper")).unwrap();
        // Truncated download (outside 1.1.0's 80–115 % size window): voice was off, the file is still freed.
        std::fs::write(rig.support().join("models/whisper/ggml-small.bin"), vec![0u8; 4096]).unwrap();
        let r = rig.run("2.0.0", "", false);
        assert!(r.m3.ran);
        assert!(!r.m3.had_voice, "no valid ggml file → voice was off in 1.x");
        assert_eq!(s.speech_model().as_deref(), Some(keys::values::SPEECH_MODEL_OFF));
        assert!(s.whisper_model_legacy().is_none() && s.whisper_removed());
        assert!(!rig.support().join("models/whisper").exists(), "empty Whisper dir removed");
        assert!(rig.downloads.borrow().is_empty());
        assert_eq!(r.whisper_freed_bytes(), Some(4096), "What's New «freed N MB» line");
        let again = rig.run("2.0.0", "", false);
        assert!(!again.m3.ran, "guarded");
        assert_eq!(again.whisper_freed_bytes(), None);
    }

    #[test]
    fn m4_m5_write_nothing() {
        let rig = Rig::new("m45");
        let s = rig.settings();
        s.set_onboarded(true);
        let r = rig.run("2.0.0", "", false);
        assert_eq!(r.m5_llm_model, keys::values::LLM_DEFAULT_1X, "onboarded 1.x user without a stored id");
        assert!(!s.defaults().contains(keys::AI_ENGINE) && !s.defaults().contains(keys::MODEL_LLM));
        s.set_llm_model("qwen3-8b-dwq");
        assert_eq!(rig.run("2.0.0", "", false).m5_llm_model, "qwen3-8b-dwq", "Qwen3 ids stay valid");
    }

    #[test]
    fn m6_imports_once_and_never_writes_chats_json() {
        let rig = Rig::new("m6");
        let v1 = rig.support().join(CHATS_V1);
        let json = r#"[{"id":"0F3C2A9E-1B7D-4C55-9E21-6A8B0C1D2E3F","title":"Synthetic chat","context":{"vault":{}},
            "messages":[{"id":"8E1F2A3B-4C5D-4E6F-8A9B-0C1D2E3F4A5B","role":"user","text":"hello","createdAt":813179263.6}],
            "updatedAt":813179263.6,"vaultPath":"/tmp/synthetic-vault"}]"#;
        std::fs::write(&v1, json).unwrap();
        let before = std::fs::read(&v1).unwrap();
        match rig.run("2.0.0", "", false).m6 {
            M6Outcome::Imported(r) => assert_eq!((r.total, r.imported, r.skipped), (1, 1, 0)),
            other => panic!("{other:?}"),
        }
        assert!(rig.support().join("chats/index.json").exists());
        assert!(matches!(rig.run("2.0.0", "", false).m6, M6Outcome::AlreadyImported));
        assert_eq!(std::fs::read(&v1).unwrap(), before, "chats.json untouched");
    }

    #[test]
    fn m6_undecodable_keeps_file_and_runs_once() {
        let rig = Rig::new("m6bad");
        let v1 = rig.support().join(CHATS_V1);
        std::fs::write(&v1, b"{not json").unwrap();
        assert!(matches!(rig.run("2.0.0", "", false).m6, M6Outcome::Undecodable(_)));
        assert_eq!(std::fs::read(&v1).unwrap(), b"{not json");
        assert!(rig.settings().chats_import_notice(), "the shell's toast is pending");
        rig.settings().set_chats_import_notice(false); // shown
        assert!(matches!(rig.run("2.0.0", "", false).m6, M6Outcome::AlreadyImported), "one toast only");
        assert!(!rig.settings().chats_import_notice());
    }

    #[test]
    fn m7_reads_every_legacy_account_without_values() {
        let rig = Rig::new("m7");
        rig.settings().defaults().set_string(keys::VAULT_PATH, "/Users/test/Документы/vault");
        let r = rig.run("2.0.0", "", false);
        let accounts: Vec<&str> = r.m7_secrets.iter().map(|(a, _)| a.as_str()).collect();
        assert_eq!(accounts, ["sage.deepseek.key", "sage.git.token:/Users/test/Документы/vault", "sage.git.token"]);
        assert!(r.m7_secrets[0].1, "fake store holds the DeepSeek key");
        assert_eq!(*rig.reads.borrow(), accounts);
    }

    #[test]
    fn m8_registers_once_respects_user_off_and_dev() {
        let rig = Rig::new("m8");
        assert_eq!(rig.run("2.0.0", "", true).m8, M8Outcome::Registered(true), "absent = 1.x default on");
        assert_eq!(rig.run("2.0.0", "", true).m8, M8Outcome::AlreadyDone);
        assert_eq!(*rig.registrations.borrow(), [true], "registered exactly once");

        let rig = Rig::new("m8off");
        rig.settings().set_launch_at_login(false);
        assert_eq!(rig.run("2.0.0", "", true).m8, M8Outcome::UserOff);
        assert!(rig.registrations.borrow().is_empty() && rig.settings().launch_defaulted());

        let rig = Rig::new("m8dev");
        assert_eq!(rig.run("2.0.0", "", false).m8, M8Outcome::NotAllowed);
        assert!(!rig.settings().launch_defaulted(), "dev/QA never consumes the guard");
    }

    #[test]
    fn m9_plans() {
        // Fresh install: the version is recorded on every launch until onboarding completes, never shown.
        let rig = Rig::new("m9fresh");
        assert_eq!(rig.run("2.0.0", "", false).m9, WhatsNewPlan::MarkAnnounced);
        assert_eq!(rig.settings().whats_new_version().as_deref(), Some("2.0.0"));
        rig.settings().set_onboarded(true);
        assert_eq!(rig.run("2.0.0", "", false).m9, WhatsNewPlan::Nothing);

        // 1.1.0 user (whatsnew = 1.1.0) and 1.0.x user (never written): the 2.0 showcase until dismissed.
        for prior in [Some("1.1.0"), None] {
            let rig = Rig::new("m9v1");
            let s = rig.settings();
            s.set_onboarded(true);
            s.set_whats_new_version(prior);
            assert_eq!(rig.run("2.0.0", "", false).m9, WhatsNewPlan::Showcase);
            assert_eq!(rig.run("2.0.0", "", false).m9, WhatsNewPlan::Showcase, "until the overlay is dismissed");
            s.set_whats_new_version(Some("2.0.0"));
            assert_eq!(rig.run("2.0.0", "", false).m9, WhatsNewPlan::Nothing);
            // 2.0.0 → 2.0.1: release-notes card.
            assert_eq!(rig.run("2.0.1", "", false).m9, WhatsNewPlan::FetchNotes);
        }
    }

    /// Acceptance (WORK.md W19): the owner's real 1.1.0 defaults, exported read-only
    /// (`defaults export com.sage.app <file>`), imported into a scratch suite. Run with
    /// `SAGE_V1_PLIST=<file> cargo test -p sage-app -- --ignored owner_1_1_0_plist`. Prints no values.
    #[test]
    #[ignore = "needs SAGE_V1_PLIST=<exported copy of the 1.1.0 com.sage.app plist>"]
    fn owner_1_1_0_plist() {
        let plist = std::env::var("SAGE_V1_PLIST").expect("SAGE_V1_PLIST");
        let rig = Rig::new("owner");
        let st = std::process::Command::new("/usr/bin/defaults")
            .args(["import", rig.suite.name(), &plist])
            .status()
            .unwrap();
        assert!(st.success());
        let s = rig.settings();
        s.defaults().synchronize();
        assert!(s.onboarded(), "the imported copy is an onboarded 1.1.0 user");
        let snapshot: Vec<(&str, bool)> = keys::ALL.iter().map(|k| (*k, s.defaults().contains(k))).collect();
        let vault = s.vault_path();
        let llm = s.llm_model_stored();

        let r = rig.run("2.0.0", "", true);
        assert_eq!(r.m1, M1Report::default());
        assert_eq!(r.m9, WhatsNewPlan::Showcase, "1.x user sees the 2.0 showcase once");
        assert!(!s.defaults().contains(keys::AI_ENGINE), "M4 writes nothing");
        assert_eq!(s.llm_model_stored(), llm, "M5 keeps the stored model id");
        assert_eq!(s.vault_path(), vault, "vault untouched");
        assert_eq!(r.m8, M8Outcome::Registered(true), "fake login item: 1.x default on");
        for (k, had) in snapshot {
            let has = s.defaults().contains(k);
            let migrated = [keys::MODEL_WHISPER, keys::SPEECH_MODEL, keys::SPEECH_WHISPER_REMOVED, keys::CHINESE_REMOVED,
                            keys::GEN_LAUNCH_DEFAULTED, keys::LANGUAGE];
            assert!(had == has || migrated.contains(&k), "{k}: present {had} → {has}");
        }
        // Idempotent: a second launch changes nothing.
        let r2 = rig.run("2.0.0", "", true);
        assert_eq!((r2.m2_chinese_mapped, r2.m3.ran, r2.m8), (None, false, M8Outcome::AlreadyDone));
        eprintln!("owner plist: m2 {:?} · m3 voice {} · m6 {:?} · m9 {:?}", r.m2_chinese_mapped, r.m3.had_voice,
                  matches!(r.m6, M6Outcome::Imported(_)), r.m9);
    }
}

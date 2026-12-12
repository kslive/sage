//! Sage's secrets (`CoreKit/Sources/Domain/SecretStore.swift`) on `kit-secrets`: device-bound AES-GCM
//! files in `<Application Support>/<dir>/Secrets/<percent-encoded account>` with the 1.1.0 salt, file
//! naming, tombstones and legacy-keychain migration (prod only). Sage semantics on top of the kit store:
//! setting an empty value deletes the secret (1.1.0 `set(nil | "")`).
//!
//! Flavor values derive from the installed identity: salt `<bundle id>.secret-store.v1`
//! (`com.sage.app.secret-store.v1` / dev `com.sage.app.rs.secret-store.v1`), keychain service = bundle id
//! in prod, none in dev (a dev build never reads or deletes the production app's keychain items).

use std::path::PathBuf;

use kit_platform::identity::AppIdentity;
use kit_secrets::{SecretStore, SecretStoreConfig, SystemKeychain, file_name};

use crate::keys::SECRET_TOMBSTONE_PREFIX;

/// DeepSeek API key (1.1.0 account).
pub const DEEPSEEK_KEY_ACCOUNT: &str = "sage.deepseek.key";
/// GLM API key (2.0).
pub const GLM_KEY_ACCOUNT: &str = "sage.glm.key";
/// Legacy global git token (fallback for vaults connected before per-vault tokens).
pub const GIT_TOKEN_ACCOUNT: &str = "sage.git.token";
/// Key material when IOKit has no IOPlatformUUID (`SecretStore.swift` `"sage-no-ioreg"`).
pub const NO_IOREG_FALLBACK: &str = "sage-no-ioreg";

/// Per-vault git token account: `sage.git.token:<vault url.path>`.
pub fn git_token_account(vault_path: &str) -> String {
    format!("{GIT_TOKEN_ACCOUNT}:{vault_path}")
}

/// The Sage store configuration for `identity`, files in `dir`.
pub fn config_for(identity: &AppIdentity, dir: PathBuf) -> SecretStoreConfig {
    SecretStoreConfig {
        dir,
        salt: format!("{}.secret-store.v1", identity.bundle_id),
        keychain_service: (!identity.is_dev).then(|| identity.bundle_id.to_owned()),
        file_name: file_name::percent_encoded_alphanumerics,
        tombstone_prefix: SECRET_TOMBSTONE_PREFIX.to_owned(),
        no_ioreg_fallback: NO_IOREG_FALLBACK.to_owned(),
    }
}

/// Installs the app-wide store for the installed identity (`<app support>/Secrets`, tombstones in the
/// app's defaults, login keychain for the legacy migration). Call once at startup after
/// `kit_platform::identity::install`; later calls return `false`.
pub fn install() -> bool {
    install_with_legacy_keychain(true)
}

/// Isolated app launches can redirect files and defaults but still share the
/// login keychain. Suppress the 1.x key migration for those launches.
pub fn install_with_legacy_keychain(allow_migration: bool) -> bool {
    let id = kit_platform::identity::get();
    let dir = kit_platform::paths::app_support().join("Secrets");
    let mut config = config_for(id, dir);
    if !allow_migration {
        config.keychain_service = None;
    }
    kit_secrets::install(SecretStore::new(
        config,
        kit_platform::prefs::standard(),
        Box::new(SystemKeychain),
    ))
}

/// Sage semantics over any store (the installed one, or a test store).
#[derive(Clone, Copy)]
pub struct Secrets<'a>(pub &'a SecretStore);

impl Secrets<'_> {
    /// Decrypted value (`nil` when absent/undecryptable; legacy keychain migration in prod).
    pub fn get(&self, account: &str) -> Option<String> {
        self.0.get(account)
    }

    /// Stores `value`; an empty value deletes the secret (1.1.0). `false` when the file write failed.
    pub fn set(&self, value: &str, account: &str) -> bool {
        if value.is_empty() {
            self.0.delete(account);
            return true;
        }
        self.0.set(value, account)
    }

    /// Deletes the secret and sets its tombstone (blocks keychain re-migration). `false` when no file existed.
    pub fn delete(&self, account: &str) -> bool {
        self.0.delete(account)
    }

    /// Non-empty value or `None` (`SettingsStore.deepseekKey()` rule: "" counts as absent).
    pub fn non_empty(&self, account: &str) -> Option<String> {
        self.get(account).filter(|v| !v.is_empty())
    }
}

/// [`Secrets`] over the installed app-wide store (panics if [`install`] was not called).
pub fn shared() -> Secrets<'static> {
    Secrets(kit_secrets::shared())
}

/// `shared().get(account)`.
pub fn get(account: &str) -> Option<String> {
    shared().get(account)
}

/// `shared().set(value, account)` ("" deletes).
pub fn set(value: &str, account: &str) -> bool {
    shared().set(value, account)
}

/// `shared().delete(account)`.
pub fn delete(account: &str) -> bool {
    shared().delete(account)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROD: AppIdentity = AppIdentity {
        bundle_id: "com.sage.app",
        app_name: "Sage",
        executable: "Sage",
        dir_name: "Sage",
        log_subsystem: "com.sage.app",
        defaults_suite_env: "SAGE_DEFAULTS_SUITE",
        protected_domains: &[],
        temp_prefix: "sage",
        is_dev: false,
    };

    #[test]
    fn flavor_config_matches_1_1_0() {
        let c = config_for(&PROD, PathBuf::from("/x/Secrets"));
        assert_eq!(c.salt, "com.sage.app.secret-store.v1");
        assert_eq!(c.keychain_service.as_deref(), Some("com.sage.app"));
        assert_eq!(c.tombstone_prefix, "sage.secret.deleted.");
        assert_eq!(c.no_ioreg_fallback, "sage-no-ioreg");
        assert_eq!((c.file_name)("sage.deepseek.key"), "sage%2Edeepseek%2Ekey");
        let dev = AppIdentity {
            bundle_id: "com.sage.app.rs",
            is_dev: true,
            ..PROD
        };
        let c = config_for(&dev, PathBuf::from("/x/Secrets"));
        assert_eq!(c.salt, "com.sage.app.rs.secret-store.v1");
        assert_eq!(c.keychain_service, None);
    }

    #[test]
    fn test_git_token_account_per_vault() {
        let a = git_token_account("/Users/me/VaultA");
        let b = git_token_account("/Users/me/VaultB");
        assert_ne!(a, b);
        assert_ne!(a, GIT_TOKEN_ACCOUNT);
        assert!(a.contains("/Users/me/VaultA"));
        assert_ne!(git_token_account("/a"), git_token_account("/b"));
        assert_ne!(git_token_account("/a"), GIT_TOKEN_ACCOUNT);
    }
}

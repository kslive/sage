//! Device-bound encrypted secret files instead of the login keychain (ported from ember-rs
//! `ember-store/src/secret_store.rs`, a port of the Swift `SecretStore` both apps ship). Why not
//! the keychain: ad-hoc signed apps get a new cdhash on every update, and the keychain partition
//! list then demands the keychain password after each update — never "fix" this back to SecItem.
//!
//! File `<dir>/<file_name(account)>` (dir 0700 on creation, file 0600 after an atomic write) =
//! CryptoKit `AES.GCM.SealedBox.combined` = nonce(12) ‖ ciphertext ‖ tag(16), AES-256-GCM,
//! random nonce, no AAD; key = SHA-256(UTF-8(IOPlatformUUID + salt)). Everything app-specific —
//! salt, directory, file-name convention, legacy keychain service, tombstone key prefix, the
//! no-IOKit fallback literal — comes from [`SecretStoreConfig`].
//!
//! Decrypted values (incl. "absent") are cached per process; a keychain migration (only with
//! [`SecretStoreConfig::keychain_service`] set) is attempted at most once per account per process
//! and never after an explicit delete (tombstone `<tombstone_prefix><account>` in the defaults).

pub mod file_name;
mod store;

pub use store::{Keychain, SecretStore, SecretStoreConfig, SystemKeychain, derive_key, open, seal};

use std::sync::OnceLock;

static SHARED: OnceLock<SecretStore> = OnceLock::new();

/// Installs the app-wide store (once, at startup; later calls are ignored and return `false`).
pub fn install(store: SecretStore) -> bool {
    SHARED.set(store).is_ok()
}

/// The app-wide store. Panics when [`install`] was never called.
pub fn shared() -> &'static SecretStore {
    SHARED.get().expect("kit_secrets::install was not called")
}

/// The app-wide store, if installed.
pub fn try_shared() -> Option<&'static SecretStore> {
    SHARED.get()
}

/// `SecretStore.get(account)` on the [`shared`] store.
pub fn get(account: &str) -> Option<String> {
    shared().get(account)
}

/// `SecretStore.set(value, account:)` on the [`shared`] store.
pub fn set(value: &str, account: &str) -> bool {
    shared().set(value, account)
}

/// `SecretStore.delete(account)` on the [`shared`] store.
pub fn delete(account: &str) -> bool {
    shared().delete(account)
}

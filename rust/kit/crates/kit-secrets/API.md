# kit-secrets API

Device-bound encrypted secret files (the Swift `SecretStore` of both apps, via ember-rs `ember-store/src/secret_store.rs`).
Thread-safe. File = CryptoKit `AES.GCM.SealedBox.combined` (nonce 12 ‖ ciphertext ‖ tag 16, AES-256-GCM, no AAD),
key = SHA-256(UTF-8(IOPlatformUUID-or-fallback + salt)); dir 0700 on creation, file 0600 after an atomic write.

```rust
pub struct SecretStoreConfig {
    pub dir: PathBuf,                        // e.g. kit_platform::paths::app_support().join("Secrets")
    pub salt: String,                        // per app + flavor
    pub keychain_service: Option<String>,    // Some = legacy keychain migration + delete on set/delete; None = never touch the keychain
    pub file_name: fn(&str) -> String,       // file_name::raw | file_name::percent_encoded_alphanumerics
    pub tombstone_prefix: String,            // defaults key `<prefix><account>` = true after an explicit delete
    pub no_ioreg_fallback: String,           // key material when IOKit has no IOPlatformUUID
}

impl SecretStore {
    pub fn new(config, defaults: &'static kit_platform::prefs::Defaults /* tombstones */, keychain: Box<dyn Keychain>) -> Self;
    pub fn get(&self, account) -> Option<String>;   // cache → decrypt file → (service set, no tombstone) one keychain migration per account per process
    pub fn set(&self, value, account) -> bool;      // seal + atomic write + 0600; removes tombstone; deletes legacy keychain item; false on write failure
    pub fn delete(&self, account) -> bool;          // tombstone + keychain delete + cache None; false when no file existed
    pub fn file_path(&self, account) -> PathBuf;    // creates dir (0700) when missing
    pub fn tombstone_key(&self, account) -> String;
    pub fn config(&self) -> &SecretStoreConfig;
}

// app-wide store
pub fn install(store: SecretStore) -> bool;   // once at startup; later calls ignored (false)
pub fn shared() -> &'static SecretStore;      // panics if not installed
pub fn try_shared() -> Option<&'static SecretStore>;
pub fn get(account) -> Option<String>; pub fn set(value, account) -> bool; pub fn delete(account) -> bool;  // on shared()

// file-name conventions
file_name::raw(account) -> String                               // account as-is (Ember)
file_name::percent_encoded_alphanumerics(account) -> String     // Swift addingPercentEncoding(withAllowedCharacters: .alphanumerics) (Sage)

// building blocks
pub fn derive_key(platform_uuid: &str, salt: &str) -> [u8; 32];
pub fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8>;
pub fn open(key: &[u8; 32], combined: &[u8]) -> Option<Vec<u8>>;
pub trait Keychain: Send + Sync { fn read(&self, service, account) -> Option<Vec<u8>>; fn delete(&self, service, account); }
pub struct SystemKeychain;   // Security.framework login keychain (kit_platform::keychain)
```

`file_name::percent_encoded_alphanumerics` output is `[A-Za-z0-9]` + uppercase `%XX` of every other UTF-8 byte —
Foundation ignores non-ASCII members of the allowed set, so Cyrillic (and every non-ASCII) character is encoded:
`sage.git.token:/Users/a b/Vault` → `sage%2Egit%2Etoken%3A%2FUsers%2Fa%20b%2FVault`, `я` → `%D1%8F`.

## App wiring (example)

```rust
kit_secrets::install(kit_secrets::SecretStore::new(
    kit_secrets::SecretStoreConfig {
        dir: kit_platform::paths::app_support().join("Secrets"),
        salt: APP_SECRET_SALT.into(),
        keychain_service: (!identity.is_dev).then(|| APP_KEYCHAIN_SERVICE.into()),
        file_name: kit_secrets::file_name::percent_encoded_alphanumerics,
        tombstone_prefix: APP_TOMBSTONE_PREFIX.into(),
        no_ioreg_fallback: APP_NO_IOREG.into(),
    },
    kit_platform::prefs::standard(),
    Box::new(kit_secrets::SystemKeychain),
));
```

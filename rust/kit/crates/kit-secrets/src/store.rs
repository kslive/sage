//! The store: crypto, config, file I/O, cache, legacy keychain migration.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use kit_platform::prefs::Defaults;
use sha2::{Digest, Sha256};

/// `SHA256(UTF8(uuid + salt))` → AES-256 key.
pub fn derive_key(platform_uuid: &str, salt: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(platform_uuid.as_bytes());
    h.update(salt.as_bytes());
    h.finalize().into()
}

/// `AES.GCM.seal(plain, using: key).combined`.
pub fn seal(key: &[u8; 32], plain: &[u8]) -> Vec<u8> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ct = cipher.encrypt(&nonce, plain).expect("AES-GCM encryption cannot fail for in-memory buffers");
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    out
}

/// `AES.GCM.open(SealedBox(combined:), using: key)`; `None` on any failure.
pub fn open(key: &[u8; 32], combined: &[u8]) -> Option<Vec<u8>> {
    if combined.len() < 12 + 16 {
        return None;
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    cipher.decrypt(Nonce::from_slice(&combined[..12]), &combined[12..]).ok()
}

/// Backend for the legacy keychain (real Security.framework in the app; swappable in tests).
pub trait Keychain: Send + Sync {
    /// `SecItemCopyMatching` (ReturnData, MatchLimitOne); `None` on any failure.
    fn read(&self, service: &str, account: &str) -> Option<Vec<u8>>;
    /// `SecItemDelete` (result ignored).
    fn delete(&self, service: &str, account: &str);
}

/// Security.framework login keychain.
pub struct SystemKeychain;

impl Keychain for SystemKeychain {
    fn read(&self, service: &str, account: &str) -> Option<Vec<u8>> {
        kit_platform::keychain::generic_password(service, account).ok().flatten()
    }
    fn delete(&self, service: &str, account: &str) {
        let _ = kit_platform::keychain::delete_generic_password(service, account);
    }
}

/// Everything app-specific about a store.
#[derive(Clone, Debug)]
pub struct SecretStoreConfig {
    /// Secrets directory (e.g. `<app support>/Secrets`); created 0700 on first use.
    pub dir: PathBuf,
    /// Appended to the IOPlatformUUID before hashing (the app's flavor-specific salt).
    pub salt: String,
    /// Legacy keychain service to migrate items from (generic passwords, same account names)
    /// and to delete them from on `set`/`delete`. `None` = migration off: the keychain is never
    /// touched (dev builds must not read or delete the production app's items).
    pub keychain_service: Option<String>,
    /// Account → file name: [`crate::file_name::raw`] or
    /// [`crate::file_name::percent_encoded_alphanumerics`].
    pub file_name: fn(&str) -> String,
    /// Defaults key prefix of the per-account delete tombstone (`<prefix><account>` = true).
    pub tombstone_prefix: String,
    /// Key material used instead of the IOPlatformUUID when IOKit has none (the app's literal).
    pub no_ioreg_fallback: String,
}

/// Decrypted values per account (`None` = known absent) and the derived device key.
#[derive(Default)]
struct Cache {
    values: HashMap<String, Option<String>>,
    device_key: Option<[u8; 32]>,
}

/// One store (the app installs one via [`crate::install`]; tests build their own).
pub struct SecretStore {
    config: SecretStoreConfig,
    defaults: &'static Defaults,
    keychain: Box<dyn Keychain>,
    cache: Mutex<Cache>,
    migration_attempted: Mutex<HashSet<String>>,
}

impl SecretStore {
    /// `defaults` holds the tombstones (the app's standard defaults, or a test suite).
    pub fn new(config: SecretStoreConfig, defaults: &'static Defaults, keychain: Box<dyn Keychain>) -> SecretStore {
        SecretStore {
            config,
            defaults,
            keychain,
            cache: Mutex::new(Cache::default()),
            migration_attempted: Mutex::new(HashSet::new()),
        }
    }

    pub fn config(&self) -> &SecretStoreConfig {
        &self.config
    }

    /// `<tombstone_prefix><account>`.
    pub fn tombstone_key(&self, account: &str) -> String {
        format!("{}{account}", self.config.tombstone_prefix)
    }

    fn lock(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Cached `SHA256(IOPlatformUUID-or-fallback + salt)`.
    fn device_key(&self) -> [u8; 32] {
        let mut c = self.lock();
        if let Some(k) = c.device_key {
            return k;
        }
        let uuid = kit_platform::hw::platform_uuid().unwrap_or_else(|| self.config.no_ioreg_fallback.clone());
        let k = derive_key(&uuid, &self.config.salt);
        c.device_key = Some(k);
        k
    }

    /// `fileURL(account)`: creates the secrets dir (0700) when missing.
    pub fn file_path(&self, account: &str) -> PathBuf {
        let dir = &self.config.dir;
        if !dir.exists() {
            let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir);
        }
        dir.join((self.config.file_name)(account))
    }

    /// Cache → decrypt file → keychain migration.
    pub fn get(&self, account: &str) -> Option<String> {
        if let Some(hit) = self.lock().values.get(account) {
            return hit.clone();
        }
        let key = self.device_key();
        let value = match std::fs::read(self.file_path(account)).ok().and_then(|d| open(&key, &d)) {
            // `String(data:encoding:.utf8)` → nil for invalid UTF-8.
            Some(plain) => String::from_utf8(plain).ok(),
            None => self.migrate_from_keychain(account),
        };
        self.lock().values.insert(account.to_owned(), value.clone());
        value
    }

    /// Encrypt + atomic write + chmod 0600; remove tombstone; delete legacy keychain item;
    /// update cache. False when the write fails.
    pub fn set(&self, value: &str, account: &str) -> bool {
        let sealed = seal(&self.device_key(), value.as_bytes());
        let path = self.file_path(account);
        if write_atomic(&path, &sealed).is_err()
            || std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).is_err()
        {
            return false;
        }
        self.defaults.remove(&self.tombstone_key(account));
        self.keychain_delete(account);
        self.lock().values.insert(account.to_owned(), Some(value.to_owned()));
        true
    }

    /// Tombstone, delete keychain item, cache nil, remove the file (false if it didn't exist).
    pub fn delete(&self, account: &str) -> bool {
        self.defaults.set_bool(&self.tombstone_key(account), true);
        self.keychain_delete(account);
        self.lock().values.insert(account.to_owned(), None);
        let path = self.file_path(account);
        if !path.exists() {
            return false;
        }
        std::fs::remove_file(path).is_ok()
    }

    fn keychain_delete(&self, account: &str) {
        if let Some(service) = &self.config.keychain_service {
            self.keychain.delete(service, account);
        }
    }

    fn migrate_from_keychain(&self, account: &str) -> Option<String> {
        let service = self.config.keychain_service.as_deref()?;
        if self.defaults.bool(&self.tombstone_key(account)).unwrap_or(false) {
            return None;
        }
        {
            let mut seen = self.migration_attempted.lock().unwrap_or_else(|e| e.into_inner());
            if !seen.insert(account.to_owned()) {
                return None;
            }
        }
        let data = self.keychain.read(service, account)?;
        let value = String::from_utf8(data).ok().filter(|v| !v.is_empty())?;
        self.set(&value, account);
        Some(value)
    }
}

/// `Data.write(to:options:.atomic)`: temp file in the same directory, then rename.
fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = dir.join(format!(".{name}.{}", uuid::Uuid::new_v4()));
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

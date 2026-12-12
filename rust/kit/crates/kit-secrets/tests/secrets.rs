//! SecretStore parity tests (ported from ember-rs `ember-store/tests/secrets.rs`). Temp dirs and
//! a kit test defaults suite only — never an app's Secrets dir or defaults domain; both are
//! removed when the tests finish (see `support`).

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use kit_secrets::{Keychain, SecretStore, SecretStoreConfig, SystemKeychain, file_name};
use support::{TempDir, TestSuite};

fn config(dir: PathBuf, service: Option<&str>) -> SecretStoreConfig {
    SecretStoreConfig {
        dir,
        salt: "kit.tests.secret-store.v1".into(),
        keychain_service: service.map(str::to_owned),
        file_name: file_name::raw,
        tombstone_prefix: "kit.tests.secret.deleted.".into(),
        no_ioreg_fallback: "kit-tests-no-ioreg".into(),
    }
}

/// Keychain item, read count, delete count.
#[derive(Default)]
struct FakeState(Option<Vec<u8>>, usize, usize);

/// In-memory keychain recording calls.
#[derive(Clone, Default)]
struct FakeKeychain(Arc<Mutex<FakeState>>);

impl Keychain for FakeKeychain {
    fn read(&self, _s: &str, _a: &str) -> Option<Vec<u8>> {
        let mut g = self.0.lock().unwrap();
        g.1 += 1;
        g.0.clone()
    }
    fn delete(&self, _s: &str, _a: &str) {
        let mut g = self.0.lock().unwrap();
        g.2 += 1;
        g.0 = None;
    }
}

#[test]
fn cryptokit_combined_format_and_key() {
    let key = kit_secrets::derive_key("00000000-0000-0000-0000-000000000000", "kit.tests.secret-store.v1");
    let sealed = kit_secrets::seal(&key, b"sk-test");
    assert_eq!(sealed.len(), 12 + 7 + 16, "nonce ‖ ciphertext ‖ tag");
    assert_eq!(kit_secrets::open(&key, &sealed).unwrap(), b"sk-test");
    let other = kit_secrets::derive_key("00000000-0000-0000-0000-000000000000", "kit.tests.dev.secret-store.v1");
    assert!(kit_secrets::open(&other, &sealed).is_none());
    assert!(kit_secrets::open(&key, &sealed[..27]).is_none(), "shorter than nonce + tag");
    // SHA256("abc") known vector: key derivation is plain SHA-256 of the concatenation.
    assert_eq!(kit_secrets::derive_key("a", "bc")[..4], [0xba, 0x78, 0x16, 0xbf]);
}

#[test]
fn set_get_delete_tombstone_and_permissions() {
    let suite = TestSuite::new();
    let d = suite.defaults();
    let tmp = TempDir::new("roundtrip");
    let dir = tmp.join("Secrets");
    let kc = FakeKeychain::default();
    let store = SecretStore::new(config(dir.clone(), Some("dev.kslive.kit.tests")), d, Box::new(kc.clone()));
    let acct = "acct-roundtrip";
    assert_eq!(store.tombstone_key(acct), "kit.tests.secret.deleted.acct-roundtrip");
    d.set_bool(&store.tombstone_key(acct), true);
    assert!(store.set("sk-123", acct));
    assert!(!d.contains(&store.tombstone_key(acct)), "set removes tombstone");
    assert_eq!(kc.0.lock().unwrap().2, 1, "set deletes the legacy keychain item");
    let file = dir.join(acct);
    assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(&file).unwrap().len(), 12 + 6 + 16);
    assert_eq!(store.get(acct).as_deref(), Some("sk-123"));
    // A fresh store (new process) decrypts the file.
    let store2 = SecretStore::new(config(dir.clone(), Some("dev.kslive.kit.tests")), d, Box::new(FakeKeychain::default()));
    assert_eq!(store2.get(acct).as_deref(), Some("sk-123"));
    // Another salt (other app / flavor) cannot.
    let other = SecretStoreConfig { salt: "kit.tests.other.v1".into(), ..config(dir.clone(), None) };
    assert_eq!(SecretStore::new(other, d, Box::new(FakeKeychain::default())).get(acct), None);
    assert!(store.delete(acct));
    assert!(!file.exists());
    assert_eq!(d.bool(&store.tombstone_key(acct)), Some(true));
    assert_eq!(store.get(acct), None);
    assert!(!store.delete(acct), "no file → false");
}

#[test]
fn keychain_migration_once_per_launch_and_tombstone_blocks() {
    let suite = TestSuite::new();
    let d = suite.defaults();
    let acct = "acct-migrate";
    let tmp = TempDir::new("migrate");
    let dir = tmp.join("Secrets");
    let kc = FakeKeychain::default();
    kc.0.lock().unwrap().0 = Some(b"legacy-key".to_vec());
    let store = SecretStore::new(config(dir.clone(), Some("svc")), d, Box::new(kc.clone()));
    d.remove(&store.tombstone_key(acct));
    assert_eq!(store.get(acct).as_deref(), Some("legacy-key"));
    assert!(dir.join(acct).exists(), "moved to the encrypted file");
    assert_eq!(kc.0.lock().unwrap().0, None, "keychain item deleted");

    // Denied / empty read: only one attempt per process.
    let acct2 = "acct-once";
    let kc2 = FakeKeychain::default();
    let once = TempDir::new("once");
    let store2 = SecretStore::new(config(once.join("Secrets"), Some("svc")), d, Box::new(kc2.clone()));
    d.remove(&store2.tombstone_key(acct2));
    assert_eq!(store2.get(acct2), None);
    assert_eq!(store2.get(acct2), None);
    assert_eq!(kc2.0.lock().unwrap().1, 1);

    // Tombstone blocks migration.
    let acct3 = "acct-tomb";
    let kc3 = FakeKeychain::default();
    kc3.0.lock().unwrap().0 = Some(b"zombie".to_vec());
    let tomb = TempDir::new("tomb");
    let store3 = SecretStore::new(config(tomb.join("Secrets"), Some("svc")), d, Box::new(kc3.clone()));
    d.set_bool(&store3.tombstone_key(acct3), true);
    assert_eq!(store3.get(acct3), None);
    assert_eq!(kc3.0.lock().unwrap().1, 0);
}

/// `keychain_service: None` (dev builds): the keychain is never read nor deleted from.
#[test]
fn migration_off_never_touches_keychain() {
    let suite = TestSuite::new();
    let d = suite.defaults();
    let acct = "acct-no-kc";
    let tmp = TempDir::new("nokc");
    let dir = tmp.join("Secrets");
    let kc = FakeKeychain::default();
    kc.0.lock().unwrap().0 = Some(b"prod-item".to_vec());
    let store = SecretStore::new(config(dir.clone(), None), d, Box::new(kc.clone()));
    d.remove(&store.tombstone_key(acct));
    assert_eq!(store.get(acct), None);
    assert!(store.set("dev-value", acct));
    assert_eq!(store.get(acct).as_deref(), Some("dev-value"));
    assert!(store.delete(acct));
    let g = kc.0.lock().unwrap();
    assert_eq!((g.1, g.2), (0, 0), "no keychain read/delete");
    assert_eq!(g.0.as_deref(), Some(&b"prod-item"[..]), "item untouched");
}

/// Swift `.alphanumerics` percent-encoded file names (accounts that embed a vault path).
#[test]
fn percent_encoded_file_names() {
    let suite = TestSuite::new();
    let d = suite.defaults();
    let tmp = TempDir::new("percent");
    let dir = tmp.join("Secrets");
    let cfg = SecretStoreConfig { file_name: file_name::percent_encoded_alphanumerics, ..config(dir.clone(), None) };
    let store = SecretStore::new(cfg, d, Box::new(FakeKeychain::default()));
    let acct = "kit.git.token:/Users/a b/Заметки";
    d.remove(&store.tombstone_key(acct));
    assert!(store.set("ghp_x", acct));
    let expect = dir.join("kit%2Egit%2Etoken%3A%2FUsers%2Fa%20b%2F%D0%97%D0%B0%D0%BC%D0%B5%D1%82%D0%BA%D0%B8");
    assert_eq!(store.file_path(acct), expect);
    assert!(expect.exists());
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names.len(), 1, "no temp file left: {names:?}");
    assert!(store.delete(acct));
}

/// Real Security.framework keychain on a throw-away service name (never an app's service).
#[test]
#[ignore = "writes (then migrates away) a throw-away item in the login keychain; run with --ignored"]
fn keychain_migration_with_system_keychain_test_service() {
    let suite = TestSuite::new();
    let d = suite.defaults();
    let service = format!(
        "dev.kslive.kit.tests.{}.{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    );
    let acct = "kit-test-api-key";
    assert_eq!(kit_platform::keychain::add_generic_password(&service, acct, b"kc-value"), 0);
    let tmp = TempDir::new("syskc");
    let dir = tmp.join("Secrets");
    let store = SecretStore::new(config(dir.clone(), Some(&service)), d, Box::new(SystemKeychain));
    d.remove(&store.tombstone_key(acct));
    assert_eq!(store.get(acct).as_deref(), Some("kc-value"));
    assert!(dir.join(acct).exists());
    assert_eq!(kit_platform::keychain::generic_password(&service, acct), Ok(None), "item removed after migration");
}

/// `KIT_REAL_SECRET_COPY=<copy of an app's secret file> KIT_REAL_SECRET_SALT=<that app's salt>`
/// — decrypts with this Mac's IOPlatformUUID and asserts a non-empty value (never printed).
#[test]
#[ignore = "needs KIT_REAL_SECRET_COPY + KIT_REAL_SECRET_SALT (a copy of a real secret file)"]
fn real_secret_copy() {
    let path = std::env::var("KIT_REAL_SECRET_COPY").expect("KIT_REAL_SECRET_COPY");
    let salt = std::env::var("KIT_REAL_SECRET_SALT").expect("KIT_REAL_SECRET_SALT");
    let data = std::fs::read(path).unwrap();
    let key = kit_secrets::derive_key(&kit_platform::hw::platform_uuid().expect("IOPlatformUUID"), &salt);
    let plain = kit_secrets::open(&key, &data).expect("decrypts");
    assert!(!String::from_utf8(plain).unwrap().is_empty());
    println!("REAL_SECRET_DECRYPTS non-empty=true len_file={}", data.len());
}

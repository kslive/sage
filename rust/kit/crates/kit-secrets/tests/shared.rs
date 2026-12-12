//! The app-wide store: install once, free functions delegate to it.

mod support;

use kit_secrets::{SecretStore, SecretStoreConfig, SystemKeychain, file_name};
use support::{TempDir, TestSuite};

#[test]
fn install_once_and_delegate() {
    assert!(kit_secrets::try_shared().is_none());
    let suite = TestSuite::new();
    let dir = TempDir::new("shared");
    let config = |dir| SecretStoreConfig {
        dir,
        salt: "kit.tests.secret-store.v1".into(),
        // Migration off: the system keychain backend is never called.
        keychain_service: None,
        file_name: file_name::raw,
        tombstone_prefix: "kit.tests.secret.deleted.".into(),
        no_ioreg_fallback: "kit-tests-no-ioreg".into(),
    };
    assert!(kit_secrets::install(SecretStore::new(config(dir.join("Secrets")), suite.defaults(), Box::new(SystemKeychain))));
    assert!(!kit_secrets::install(SecretStore::new(config(dir.join("Other")), suite.defaults(), Box::new(SystemKeychain))));
    assert_eq!(kit_secrets::shared().config().dir, dir.join("Secrets"));
    assert!(kit_secrets::set("v", "acct-shared"));
    assert_eq!(kit_secrets::get("acct-shared").as_deref(), Some("v"));
    assert!(kit_secrets::delete("acct-shared"));
    assert_eq!(kit_secrets::get("acct-shared"), None);
}

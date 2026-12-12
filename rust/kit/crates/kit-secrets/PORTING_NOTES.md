# kit-secrets porting notes

Source: ember-rs v2.0.0 `ember-store/src/secret_store.rs` + `ember-store/tests/secrets.rs` (port of Ember's Swift
`Core/Settings/SecretStore.swift`; Sage 1.1.0 `CoreKit/Sources/Domain/SecretStore.swift` is the same scheme).

Kept as-is:
- Bit-exact CryptoKit format (nonce 12 ‖ ct ‖ tag 16, AES-256-GCM, no AAD), key = SHA-256(IOPlatformUUID + salt)
  (Ember verified a real 1.x secret decrypts; `real_secret_copy` test re-checks any app's copy on demand).
- Atomic write = temp file in the same dir + rename, then chmod 0600; dir created 0700.
- Per-process cache of decrypted values (incl. absent) and of the device key; one keychain migration attempt per
  account per process; tombstone blocks migration; `set` removes the tombstone and deletes the keychain item.
- Keychain backend is a trait so tests count calls; the app uses `SystemKeychain`.

## kit changes vs ember-store
- `SecretStore::new(dir, salt, service, defaults, keychain)` → `new(SecretStoreConfig { dir, salt,
  keychain_service: Option, file_name, tombstone_prefix, no_ioreg_fallback }, defaults, keychain)`.
  - `keychain_service: None` disables the legacy keychain completely (no read, no delete) — dev builds must never
    `SecItemCopyMatching`/`SecItemDelete` the production app's items (spec 03 §8 "keychain migration disabled").
  - `tombstone_prefix` replaces the hard-coded `ember.secret.deleted.`; `tombstone_key` is now a method.
    Ember: `ember.secret.deleted.`; Sage: `sage.secret.deleted.`.
  - `file_name` replaces the raw `dir.join(account)`: `file_name::raw` (Ember) or
    `file_name::percent_encoded_alphanumerics` (Sage).
  - `no_ioreg_fallback` replaces `ember_platform::hw::NO_IOREG`; `kit_platform::hw::platform_uuid()` now returns
    `Option` (Ember `"ember-no-ioreg"`, Sage `"sage-no-ioreg"`).
- `shared()` (a `LazyLock` built from the Ember flavor) → `install(SecretStore)` once at startup + `shared()` /
  `try_shared()`; free `get/set/delete` delegate to it.
- Dropped: `cloud_key` / `set_cloud_key` / `delete_cloud_key` (depended on `ember_core::CloudProvider` + Ember keys) →
  app glue over `kit_cloud::CloudKeys::account(p)` + `kit_cloud::CloudPrefs::forget_provider(p)`; the
  `EMBER_CHECK_DEV_SECRET` test (Ember dev-import script). `EMBER_REAL_SECRET_COPY` → `KIT_REAL_SECRET_COPY` +
  `KIT_REAL_SECRET_SALT` (ignored test).
- The real-keychain migration test is `#[ignore]` (it writes a throw-away login-keychain item).

## Foundation `.alphanumerics` percent-encoding — spec 03 correction
Spec 03 §6.2 / risk 4 says Cyrillic letters stay raw because `.alphanumerics` is Unicode L*/M*/N*. Measured on this Mac
(macOS 26.5, `swift` + Foundation, both `String` and `NSString` paths): `addingPercentEncoding(withAllowedCharacters:
.alphanumerics)` percent-encodes EVERY non-ASCII scalar (Apple docs: "Non-7-bit ASCII characters in allowedCharacters
are ignored"), even though `CharacterSet.alphanumerics.contains("я")` is true. Oracle vectors are in
`src/file_name.rs` (`foundation_oracle`): `sage.git.token:/Users/я/Заметки-2` →
`sage%2Egit%2Etoken%3A%2FUsers%2F%D1%8F%2F%D0%97%D0%B0%D0%BC%D0%B5%D1%82%D0%BA%D0%B8%2D2`. No `icu_properties`
needed; the implementation keeps `[A-Za-z0-9]` and encodes every other UTF-8 byte as uppercase `%XX`.

## Left for P1 (Sage glue)
- Sage config: salt `com.sage.app.secret-store.v1` (dev `com.sage.app.rs.secret-store.v1`), service `com.sage.app`
  (dev: `None`), `percent_encoded_alphanumerics`, tombstone `sage.secret.deleted.`, fallback `sage-no-ioreg`,
  dir `<Application Support>/Sage/Secrets` (dev `Sage RS`).
- Sage Swift `set(nil | "")` deletes; kit `set("")` stores an empty value (Ember semantics) → the Sage wrapper maps
  empty to `delete`.
- Sage reads tombstones with `UserDefaults.bool(forKey:)` (also true for `"YES"`/non-zero numbers); kit uses
  `Defaults::bool` (`as? Bool`). Only the app itself writes the tombstone (`true`), so identical in practice.
- Sage Swift has no per-process cache; kit caches. Any second process that writes secrets (none planned; sage-mcp
  does not need them) would need a fresh `SecretStore`.

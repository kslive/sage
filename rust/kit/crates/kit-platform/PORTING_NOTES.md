# kit-platform — porting notes

- **prefs**: `bool()` mirrors `object(forKey:) as? Bool` (the pattern of every Swift Bool key), `string()` mirrors
  `string(forKey:)`. Domain = `standardUserDefaults` inside the identity's bundle, else a suite named after the bundle
  id (tests/tools). Writes to `identity.protected_domains` panic.
- **http**: one NSURLSession per call (default or ephemeral config) with a Rust delegate instead of
  `URLSession.shared` / async APIs; same stack, cache (keyed by bundle id), proxies. `download` reports progress per
  `didWriteData` like `UpdateEngine.DownloadDelegate`; the finished file is moved to `$TMPDIR/<temp_prefix>-dl-<UUID>`
  (callers move it on, e.g. the updater to `<temp_prefix>-update-<UUID>.zip`). `stream_lines` reproduces Foundation's
  `AsyncLineSequence` splitting (CR/LF/CRLF/VT/FF/NEL/LS/PS, empty lines skipped).
- **hw::platform_uuid**: same IOKit calls as SecretStore.swift (Ember and Sage); returns `None` on failure so each app
  keeps its own literal fallback; verified equal to `ioreg -rd1 -c IOPlatformExpertDevice`.
- **log**: os_log via a 15-line C shim (`csrc/oslog.c`, built with `cc`) because os_log's format/argument buffers are
  compile-time macros. `Logger.warning` maps to the error level like Swift's `os.Logger`.
- **notify**: `UNUserNotificationCenter` throws in unbundled processes, so all calls are no-ops there (tests).
- **fswatch**: kqueue `EVFILT_VNODE`/`NOTE_WRITE` on the directory with a dedicated thread instead of a GCD vnode
  source on the main queue; the debounce (re-armed per event) runs on that thread and `on_main` hops to the main
  queue to call the handler — same observable timing (event + 0.3 s quiet → one reload).
- **format**: real `NSDateFormatter` / `NSCalendar.currentCalendar` like Swift, formatter cache keyed `bcp47|format`.
  Language is passed as a raw value / bcp47 string (no app domain types in kit).
- Tools: `paths::{app_support_of, caches_of}` (non-creating, any identity), `prefs::{copy_persistent_domain,
  persistent_domain_keys}`.

## kit changes vs ember-platform (Ember 2.0, ed35442)
- `flavor` (compile-time `prod`/`dev` features, hard-coded Ember identities) → `identity` (runtime `install` of an
  app-owned `&'static AppIdentity`). Secret salt, keychain service, updater/login-item switches and call-detect prefix
  moved out of the identity: they belong to the crates/apps that use them.
- `paths`: only generic roots stay (`app_support`, `caches`, `models_root`, `pending_update_dir`, …). Ember files
  (`ember.sqlite`, `rec`, `Templates`, `Secrets`, GigaAM/TinyASR/MLX model dirs, live log, export dir) moved out —
  callers derive them or pass them to the crate config.
- `prefs`: `EMBER_DEFAULTS_SUITE` / `PROD_DOMAIN` guard → `identity.defaults_suite_env` / `identity.protected_domains`.
- `hw::platform_uuid` returns `Option` (app-specific fallback literal); `NO_IOREG` removed.
- `log`: C shim symbols `kit_os_log_*`; subsystem from the identity. ObjC classes `KitPlatform*`; temp files and thread
  names via `identity.temp_prefix` / `kit-*`.
- Removed Ember-only modules `calendar` (EventKit meeting titles; drops the objc2-event-kit dependency) and `sage`
  (Ember's "Open in Sage" integration).

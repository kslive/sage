# kit-updater porting notes

Ported from ember-updater (Ember 2.0, itself a port of the Swift 1.7.1 updater).

Quirks kept as-is (1:1 with the Swift 1.7.1 updater):
- Version compare ignores the `-suffix` entirely (`1.5.0-beta.1 == 1.5.0`); ties in `pick_update` keep the first max.
- First `.zip` / first `.sha256` asset win; sidecar hash wins over the notes hash; labelled `sha-?256` form first,
  then a standalone 64-hex token; 65+ hex runs are rejected; releases without any checksum are dropped.
- `$TMPDIR/<temp_prefix>-<UUID>.zip`: Swift never deletes it; the port deletes it after staging and on any download /
  checksum failure, and every check sweeps leftovers (crash mid-download, 1.x zips) (PLAN §11).
- Silent check errors leave the phase untouched; errors in silent auto-download DO surface as `Failed`.
- Cold-launch check bypasses the throttle and runs even before onboarding.
- `installDestination` uses `NSURL.resolvingSymlinksInPath`, which strips a leading `/private` — so the
  `/private/var/folders/` prefix test practically never matches; only the `/AppTranslocation/` test protects. Kept.
- Swap script byte-identical (incl. blank relaunch line when `relaunch == false`). Script quirk: if the shell gets
  SIGTERM/HUP during `mv NEW DST`, the trap restores `.bak` but the shell then continues into the `else` branch and
  `rm -rf "$DST"` removes the restored bundle. Ported unchanged; a SIGKILL mid-swap is recovered by `selfHeal`.
- Notification: title `config.app_name`, body `update.notify` with `{v}`, once per version (`keys.notified`).

Deviations (harmless):
- Helper spawned with `process_group(0)` (own process group) and stdin=/dev/null — survives terminal Ctrl-C.
- SHA-256 is streamed from the downloaded file in 1 MiB chunks instead of loading it whole.
- Swift task cancellation → generation counter + `CancelToken`; stale worker results are dropped.
- Unknown content length reported as `total = -1` (like `NSURLSessionTransferSizeUnknown`) → fraction 0.
- Install-destination safety guard: besides the translocation checks, refuse unless the resolved bundle path ends in
  `.app` and its `Info.plist` `CFBundleIdentifier` equals `config.bundle_id` — a `cargo run` binary in `target/` or
  a foreign bundle is never swapped. Real installs always pass.
- Non-2xx zip download: hashed like Swift (`download_any_status`) → `checksumMismatch`.

## kit changes vs ember-updater

Parametrized (`UpdaterConfig`, passed by the app):
- `REPO = "kslive/ember"` → `config.repo` (GitHub feed `…/repos/<repo>/releases?per_page=20`); `UpdateEngine::github()` /
  `with_feed(url, staging)` → `UpdateEngine::new(&config)` with `config.feed_url: Option<String>` as the override.
- `USER_AGENT = "Ember-Updater"` → `config.user_agent` (feed, notes, sidecar and zip requests).
- `keys::*` consts (`ember.update.*`, `ember.onboarded`) → `config.keys: UpdaterKeys`, one explicit name per field so an
  app can keep arbitrary 1.x spellings; `UpdaterKeys::with_prefix(p)` gives the `<p>.update.*` layout.
- `ember-update-<UUID>.zip` → `<config.temp_prefix>-<UUID>.zip` (`UpdaterConfig::new` default:
  `<identity.temp_prefix>-update`).
- Staging dir → `config.staging_dir` (default `<Application Support>/<identity.dir_name>/PendingUpdate`).
- Notification title "Ember" → `config.app_name`; new `config.notify_available` (off → no system notification and
  `keys.notified` untouched; the app shows `UpdaterPhase::Available` itself).
- Install guard compared against `flavor::identity().bundle_id` → `config.bundle_id`
  (`install_destination_for(resolved, bundle_id)`); `apply_pending_on_quit(host, &config)`.

Moved out to the app:
- Enable/disable gating (`system_engine`, `is_enabled`, `UpdaterService::system`, `FEED_ENV = "EMBER_UPDATE_FEED"`,
  `flavor::identity().updater_enabled`): the app decides whether to create the service; `feed_from_env(var)` keeps the
  "blank env = unset" rule for whatever env name the app uses.
- `SystemHost` localization (`ember_core::LocalizedStrings::current`) → `SystemHost.localize: fn(&str) -> String`;
  current-version fallback `"1.3.0"` → `SystemHost.version_fallback`.
- `ember_core::AppLanguage` in `ReleaseNotes::localized_section` → `kit_updater::NotesLanguage { En, Ru }`.

Not in kit (app policy, P1): Sage 1.x body-hash release check, Sage's `ReleaseNotes.announcement` tail-marker cut,
update cadence choices beyond `UpdaterTimings`, Sage key names (expressible via `UpdaterKeys { .. }`, spec 03 §6.1).

Tests: all unit tests + e2e ported (local 127.0.0.1 fake feed, sandbox bundles in `$TMPDIR`, in-memory defaults);
new e2e tests cover explicit legacy key names + notifications off and the configured User-Agent / temp prefix. The
real-release gate is `#[ignore]` and generic (`KIT_OTA_ZIP`, `KIT_OTA_BUNDLE_ID`, `KIT_OTA_FROM`, `KIT_OTA_ARCHS`).

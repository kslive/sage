# kit-updater API

OTA updater over GitHub-release feeds (ported from ember-updater, itself a port of the Swift 1.x
`UpdateEngine` / `UpdaterService` / `UpdateLogic` / `ReleaseNotes`). App-agnostic: everything app-specific comes in
through `UpdaterConfig`; defaults/bundle/notifications/localization go through `UpdaterHost`.

## Config

```rust
pub struct UpdaterKeys {          // UserDefaults key names, one per field
    auto_update,      // Bool, missing = true
    last_check,       // Date (CFDate)
    pending_version,  // String
    pending_path,     // String (staged .app)
    last_announced,   // String ("What's new" shown for this version)
    notified,         // String (last version a notification was posted for)
    onboarded,        // Bool, read only
}
UpdaterKeys::with_prefix("app")   // app.update.autoUpdate / .lastCheck / .pending.version / .pending.path
                                  // / .lastAnnounced / .notified, app.onboarded
UpdaterKeys { auto_update: "x.update.auto".into(), .. }  // any 1.x spelling, field by field

pub struct UpdaterConfig {
    repo,              // "owner/name" → https://api.github.com/repos/<repo>/releases?per_page=20
    user_agent,        // "<App>-Updater"
    keys: UpdaterKeys,
    temp_prefix,       // $TMPDIR/<temp_prefix>-<UUID>.zip, deleted after staging / any failure; debris swept per check
    app_name,          // notification title
    notify_available,  // system notification for "available" in manual mode (false → app shows Phase::Available itself)
    staging_dir,       // unzip target, removed by the swap helper
    bundle_id,         // install-destination guard: running bundle's CFBundleIdentifier must match
    feed_url: Option<String>, // override: GitHub-shaped /releases list URL (dev builds, tests)
}
UpdaterConfig::new(identity, repo, user_agent, keys)
    // app_name/bundle_id from identity, temp_prefix "<identity.temp_prefix>-update",
    // staging <Application Support>/<dir_name>/PendingUpdate, notify on, GitHub feed
config.github_feed_url(), config.effective_feed_url()
kit_updater::feed_from_env("APP_UPDATE_FEED") -> Option<String>   // blank/unset → None
```
Whether the updater runs at all (e.g. dev flavor only with a feed override) is the app's decision: it simply does
not create the service.

## App wiring

```rust
use kit_updater::{SystemHost, UpdaterConfig, UpdaterEvent, UpdaterService, UpdaterTimings};

let host = Arc::new(SystemHost { version_fallback: "1.0.0", localize: app_strings::current });
let updater = UpdaterService::new(host, config.clone(), UpdaterTimings::default(), Arc::new(move |ev: UpdaterEvent| {
    kit_platform::main_thread::run_on_main(move || model.apply_updater_event(ev)); // never call back synchronously
}));
// applicationWillTerminate:
UpdaterService::apply_pending_on_quit(&SystemHost { .. }, &config);
```
`new` does init steps synchronously (autoUpdate, `phase = UpToDate(lastCheck)`, clear applied pending keys,
`selfHeal`), then starts the timer, the cold-launch check and What's New loading on worker threads.

`UpdaterTimings { background_interval /*throttle of check_in_background*/, poll_interval /*timer period*/,
cold_launch_delay, cold_launch_forced /*true: launch check skips the throttle*/ }`: `Default` = Ember 1.7.1
(30 min / 30 min / 1.5 s / forced); `UpdaterTimings::sage_1x()` = Sage 1.x (6 h / 24 h / 0 s / throttled — Sage creates
the service once the main shell is shown, like 1.x's `.task`).

| Swift | Rust |
|---|---|
| `@Published phase` | `phase() -> UpdaterPhase` + `UpdaterEvent::Phase(..)` |
| `@Published whatsNew` | `whats_new() -> Option<WhatsNew{version, body, showcase}>` + `UpdaterEvent::WhatsNew(..)`; `showcase` = built-in 2.0 screen (empty body), decided by `UpdateLogic::whats_new_plan(onboarded, last_announced, current)` |
| `autoUpdate` (get/set, persisted) | `auto_update()`, `set_auto_update(bool)` + `UpdaterEvent::AutoUpdate` |
| `currentVersion`, `lastCheck` | `current_version()`, `last_check()`; `config()` |
| `pendingRelease` (Sage 1.1.0) | `pending_release() -> Option<UpdateRelease>` (being downloaded / ready); `download_progress() -> Option<UpdateProgress{received, total}>` (last chunk, honest bytes) |
| didBecomeActive observer | app calls `did_become_active()` |
| throttled check | `check_in_background()` |
| "Check for updates" | `check_now()` |
| "Download" | `update()` (only in `Available`) |
| "Restart" | `restart()` (arms helper with relaunch, then `host.terminate()`) |
| `dismissWhatsNew()` | `dismiss_whats_new()` |
| `applyPendingOnQuit()` | `UpdaterService::apply_pending_on_quit(&host, &config)` |

`UpdaterPhase { Idle, Checking, UpToDate(SystemTime), Available(UpdateRelease), Downloading(f64 0…1), ReadyToInstall(UpdateRelease), Installing, Failed(String /*already localized*/) }`.
Localization keys requested from the host: `update.notify` (`{v}` placeholder), `update.err.translocated`,
`update.err.{checksum,missingChecksum,noApp,install,network}` (`error_key(&e)`); the host maps them to its own tables.

What's New text: `ReleaseNotes::localized_section(&wn.body, NotesLanguage::{En, Ru})`; `ReleaseNotes::strip_footer`.

Events are emitted from worker threads while the service's state lock is held (keeps ordering) — the sink must only
enqueue/hop to main.

## Host

`UpdaterHost` (defaults get/set/remove incl. CFDate, `resolved_bundle_path`, `current_version`, `notify`, `localized`,
`terminate`, `apply_on_quit` default = real detached helper). `SystemHost { version_fallback, localize }` = real app
(`kit_platform::prefs` of the installed identity, `NSBundle.mainBundle`, `kit_platform::notify`, AppKit terminate).
Tests use in-memory hosts.

## Lower level
- `UpdateLogic::{compare_versions, is_newer, is_parseable_version, pick_update, sha256_from_notes, decode_github_releases, should_check, whats_new_plan}`; `UpdateRelease`, `UpdateProgress{received,total}.fraction()`, `UpdateChannel`, `UpdateError` (+ `error_key(&e)`), `WhatsNewPlan`, `SHOWCASE_MAJOR`.
- `UpdateEngine::new(&config)`: `feed_url()`, `staging_dir()`, `check_for_update`, `notes(version)` (feed URL without query + `/tags/v<ver>`, 404 → `None`), `download_and_verify(release, &progress, &CancelToken)` (verified zip, caller deletes it after staging; nothing left on error), `stage(zip)`, `remove_stale_downloads()` (deletes `$TMPDIR/<temp_prefix>-<UUID>.zip`; only while no download is in flight), `UpdateEngine::apply_on_quit(src, dst, relaunch)`.
- `engine::{swap_script, spawn_swap_helper, install_destination_for(resolved, bundle_id), bundle_identifier, self_heal_at, sha256_hex_of_file, OPEN_BIN}`; `resolving_symlinks_in_path`.

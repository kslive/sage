# kit-qa — porting notes

Ported from ember-rs `ember-app/src/dev.rs` (447 lines) + `ember-app/src/qa.rs` (1994 lines), Ember 2.0
ed35442. Most of both files is app-neutral AppKit QA machinery and moved here nearly verbatim: the
step runner (one step per run-loop turn, `wait`/`until`/`quit`/`snap`), JSON-lines results, the
focus guards (menu tracking / app activation / key window → failed `guard` steps with call stacks),
`NSWorkspace` external-open suppression, window concealment (class-level `NSWindow` overrides),
target resolution (texts, AX tree of other windows, `|>` button search, `popup[n]`/`field[n]`),
synthesized clicks/keys (US + Russian layouts), menus, live resize, text/pixel watchers, the
main-thread heartbeat with the `sample` stall watchdog, `dump`/`snap-others`, the temp-home guard.

## kit changes vs ember-app dev.rs / qa.rs
- App identity injected: env names are `<QaConfig::env_prefix>_*` (were `EMBER_*`), snaps default to
  `~/Library/Logs/<identity dir_name>/snaps`, the App Nap activity reason is `<app_name> live QA`,
  the smoke defaults suite is `<bundle_id>.smoke-tests` through `identity.defaults_suite_env`.
- `Targets` lost the Ember `AppContext` and `OverlayController`: it holds the `MainWindow`, root
  `Host`, status menu and a `Box<dyn QaApp>`. Ember's model verbs stay in Ember and are app verbs
  there: `route`, `record`, `open`, `select`, `assert-state`, `assert-route`, `assert-overlay`
  (helper: `verbs::assert_window_shown`), `assert-editor-ready`, `assert-meeting`, `assert-export`;
  `wait:idle` became `QaApp::wait`.
- Concealed classes: `_NSPopoverWindow` (while `offscreen:on`) is built in; Ember's hard-coded
  `EmberUIOverlayPanel` became `QaConfig::always_concealed` (≤ 3 classes).
- Offscreen park: `kit_ui::testing::park` (was `ember_app::qa_park`, moved to kit-ui by KitUi).
- `mark:<label>` / `relief` (were Ember `bench.rs`) are generic runner verbs writing
  `<PREFIX>_BENCH_MARKS` (used by `scripts/lib/mem-bench.sh`); the rest of `bench.rs` (synthetic
  audio, mock DeepSeek, stage marks) is Ember.
- Not ported (Ember): `launch` / `QuietPlatform` / `quiet_services` (the app decides what
  `no_prompts()` swaps), `smoke()` content (kit gives `smoke_dir`, `write_png`, `menu_titles`).
- `EmberQAKey_*` runtime subclasses → `KitQAKey_*`. `intercept_activate`, `ws_state`, `wild` are public.
- Tests: Ember had none for these files; kit adds unit tests for env naming, hook detection,
  temp-home isolation, step splitting, wildcards, target specs, chords. Verbs themselves are
  exercised by an app's live QA (they need a running app).

# kit-visual-diff — porting notes

Ported from ember-rs `ember-visual-diff` (Ember 2.0, ed35442). The diff engine (`diff.rs`), report
(`report.rs`), snapshot self-test (`selftest.rs` + `selftest/scene.swift`) and the animation
harness (`anim/mod.rs`: capture, α(t) curves, phase alignment, structural CA check, HTML report)
are unchanged in behavior.

## kit changes vs ember-visual-diff
- Library instead of a binary: `main.rs` became `cli` (`cli::App` + `unsafe fn cli::main`), the runner
  `case::run`/`run_case`/`compare_files`, the `Case` type moved from `catalog/mod.rs` to `case.rs`,
  the glob filter to `glob.rs`.
- Dropped (Ember-specific, each app owns its own): `catalog/` (primitives/design/screens cases built
  on ember_design / ember_core / ember_app and Ember copy/tokens), `anim/scenarios.rs` and
  `anim/meeting.rs` (Ember screens), `examples/` (cloud_settings_shots, shell_timeline,
  whats_new_showcase), the `screens` feature, the `render_refs` build of Ember's
  `tools/swiftui-ref` and the default reference/anim dirs (now `cli::App::{render_refs,
  default_refs, anim_swift_dir}`).
- Kept from `anim/scenarios.rs`: the generic `Scenario`/`Step` types (+ `Scenario::new`,
  `Step::run`) and the engine-level `primitives()` scenarios (plain kit-ui views; their SwiftUI
  twin is `Primitives.swift` of the app's `swiftui-ref-anim` tool).
- Parametrized: the reference tool's background (`Backdrop`, was `#0E0E10`/`#FAF9F7` literals), the
  per-scenario global reset (`CaptureEnv::reset`, was Ember's accent/language reset), the report
  title (was "SwiftUI (Ember 1.7.1) vs Rust"), "deliberate 2.0 change" → "deliberate change",
  fonts (`App::register_fonts`; selftest takes an explicit fonts dir with `Geist-SemiBold.ttf`,
  e.g. `crates/kit-ui/tests/fixtures/fonts`), the defaults suite (`<identity bundle_id>.visual-diff-tests`
  through the identity's `defaults_suite_env`, was `EMBER_DEFAULTS_SUITE`), the refs env var
  (`App::refs_env`, was `EMBER_VISUAL_REFS`).
- Renamed: `EMBER_ANIM_RENDER_IN_CONTEXT` → `KIT_ANIM_RENDER_IN_CONTEXT`, ObjC class
  `EmberVisualDiffTextLayer` → `KitVisualDiffTextLayer`.
- Tests: the ported unit tests (diff, report, glob) plus runner/manifest/CLI/scenario tests; the
  selftest is `#[ignore = "needs swiftc and a GUI session …"]`.

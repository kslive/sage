# Sage 2.0 for macOS

The shipping application is the [Rust workspace](../../rust/Cargo.toml). The Swift project at the repository root contains the 1.x application. Use the [build instructions](../../README.md#build-from-source) for Sage 2.0.

## Code map

Paths in this table are relative to `rust/`.

| Component | Where to start |
| --- | --- |
| App startup, windows, settings and updates | [sage-app](../../rust/crates/sage-app/src) connects the UI to the services. `flavor.rs` selects the app identity and `migrations.rs` handles upgrades. |
| Interface | [ui](../../rust/crates/sage-app/src/ui) contains the shell, sidebar, editor host, chat, search, onboarding and release highlights. [sage-design](../../rust/crates/sage-design) supplies shared styles. |
| Markdown editor | [editor-src](../../rust/editor-src) contains the CodeMirror source. WebKit loads local files from [resources/editor](../../rust/resources/editor). |
| Files, search and Git | [sage-vault](../../rust/crates/sage-vault) owns the note tree and file operations. [sage-core](../../rust/crates/sage-core) holds shared data types, preferences and localized strings. |
| Chat | [sage-ai](../../rust/crates/sage-ai) routes requests, assembles context and keeps conversations. [sage-tools](../../rust/crates/sage-tools) implements actions on notes. |
| Voice | [sage-speech](../../rust/crates/sage-speech) selects and configures the speech engine. |
| Shared macOS code | [Kit](../../rust/kit/README.md) provides AppKit and Core Animation views, local inference, cloud clients, audio and updates. Its source and separate Cargo lockfile are in this repository. |
| Evaluation | [sage-eval](../../rust/crates/sage-eval) runs scripted scenarios. The structural replica has generated note bodies and preserves repeated names and date patterns for search and path resolution tests. |

## Development and user data

Build `dev` for interactive testing. It produces `Sage RS.app` with bundle ID `com.sage.app.rs`, its own defaults, an application support folder named `Sage RS` and the `sage-rs` URL scheme. A folder selected in the editor is still a real folder on disk. Use a disposable vault to test writes, deletes and sync.

The `prod` flavor produces `Sage.app` with the existing `com.sage.app` identity and `sage` URL scheme. Keep the 1.x defaults and data paths stable across upgrades. The production build script refuses `--install`.

## Checks for contributors

Run the [workspace tests](../../README.md#build-from-source) and the suites relevant to your change. Start in `rust/`. The editor uses Node.js and npm.

```sh
(cd editor-src && npm ci && npm run build && npm test)
git diff -- resources/editor/editor.js
```

- [First launch](../../rust/crates/sage-app/tests/first_run.rs) checks the setup steps, preview conversation, motion and release highlights. Preview replies are scripted and run locally.
- [Chat](../../rust/crates/sage-app/tests/chat_panel.rs) and [settings](../../rust/crates/sage-app/tests/settings_interaction.rs) exercise input, navigation and interactions in native windows.
- [Benchmarks](../../rust/scripts/bench.sh) compare measured times with budgets. See the [measurement notes](PERFORMANCE.md) for memory, note switching and local generation. Some tests require model weights, a separate copy of a vault or a live network connection. Cargo marks these tests as ignored in the standard run.

## Releasing an update

Use a full Git checkout with the `v1.0.3` and `v1.1.0` tags. [The Swift harness](../../rust/tools/swift-updater-1x/build.sh) reads those sources with `git show` and verifies them against its lock file. It redirects the installation destination and relaunch command into a temporary environment.

1. Build `prod --universal`. Check the bundle identity, minimum OS, signature and both CPU slices.
2. Upload one ZIP and one SHA-256 sidecar to the stable release. Keep the ZIP checksum as the only 64-character hexadecimal string in the release body. Sage 1.x reads the first match.
3. Keep the TinyASR executable on its own prerelease, outside the stable update channel. The filename, size and digest must match [the speech configuration](../../rust/crates/sage-speech/src/config.rs).
4. Run both checks below with the candidate release notes in `notes.md`. For a draft, add `--release-json` and `--helper-release-json` with the corresponding GitHub API responses to the first command.
5. After publishing, download both assets from the public feed, compare them byte for byte with the tested files and repeat the checks. Verify that the stable release is offered to 1.x and that 2.0.0 does not offer itself.

```sh
zip=dist.noindex/Sage-2.0.0.zip
scripts/release-check.sh --version 2.0.0 --body notes.md \
    --asset "$zip" --asset "$zip.sha256"
scripts/rehearse-ota.sh --zip "$zip" --sha256 "$zip.sha256" --body notes.md \
    --from 1.0.x,1.1.0 --mode quit,restart --scenario all --launch
```

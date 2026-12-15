<div align="center">

**English** · [Русский](README.ru.md)

<img src="docs/sage.png" width="92" alt="Sage app icon">

# Sage

**Markdown notes for Mac, Android phones and tablets.**

[**Android 0.1.2 · APK**](https://github.com/kslive/sage/releases/download/android-v0.1.2/Sage-Android.apk) · [**macOS 2.0.0 · ZIP**](https://github.com/kslive/sage/releases/download/v2.0.0/Sage-2.0.0.zip) · [Build from source](#build-from-source)

Android 9+ · macOS 15+ on Apple Silicon and Intel · English and Russian

</div>

Open a local folder on your Mac or keep your Markdown files in a GitHub repository to edit them on both devices.

## Android

![Sage on an Android tablet showing folders, a project checklist and links to related notes](docs/screenshots/android-tablet-en.png)

1. [Install the APK](https://github.com/kslive/sage/releases/download/android-v0.1.2/Sage-Android.apk) on a phone or tablet. If you already have Sage for Android, install it over the existing app to keep local edits.
2. Paste a fine-grained GitHub token for your notes repository. Give it **Contents** read and write access for two-way sync. The repository needs at least one commit. If the token opens several repositories, choose one.
3. Edit offline, search across notes or follow a `[[wiki link]]`. In **Settings → GitHub**, review pending edits and recent commits. Sync on change, every five minutes, hourly or manually. Timers run while Sage is open and catch up when you return.

Sage for Android works independently of a Mac. AI, chat and dictation are Mac features. Use **Settings → Updates** to check for new Android builds. Android asks before installing one.

[Android release notes](https://github.com/kslive/sage/releases/tag/android-v0.1.2) · [SHA-256](https://github.com/kslive/sage/releases/download/android-v0.1.2/Sage-Android.apk.sha256) · [Sync, limits and build instructions](android/README.md)

## macOS

[Download Sage 2.0.0](https://github.com/kslive/sage/releases/download/v2.0.0/Sage-2.0.0.zip) · [Mac release notes](https://github.com/kslive/sage/releases/tag/v2.0.0)

Open an existing folder of Markdown files or start with an empty one. Write in the editor, search across folders, and ask Sage to work with a note, a folder, or the whole vault. Your notes stay on disk as ordinary `.md` files.

![Sage 2.0 showing the steps behind a weekly summary and the resulting note](docs/screenshots/sage-2-en.png)

## From a question to a note

1. **Pick the scope.** Open a project folder, choose Chat with Sage and select the folder as context.
2. **Ask a question.** Try “Which decisions did we make this week? Link each one to the meeting notes.”
3. **Check the sources.** Expand the steps to see which files Sage read. Follow a link to inspect the original, then return to the conversation.
4. **Save the result.** Ask Sage to create a note or update an existing one. Review the change in chat and use **Undo** if needed.

Search chat history to pick up a previous conversation. In the editor, select a passage to rewrite or translate, use the slash menu to insert a block, or follow a `[[wiki link]]` to another note. Optional Git sync keeps a history in the repository you configure.

## Choose where AI runs

| Option | What to expect |
| --- | --- |
| **On Mac** | Download a model once and use it offline. Qwen3.5 comes in 2B, 4B and 9B sizes. GigaChat 3.1 Lightning is also available. Existing Qwen3 downloads still work. |
| **DeepSeek or GLM** | Add your own API key. The selected provider receives your prompt and the note context used to answer it. Switch engines in the chat header. |
| **Dictation** | Speech recognition runs on the Mac. TinyASR requires Apple Silicon. GigaAM v3 recognizes Russian on Apple Silicon and Intel. You can skip dictation during setup. |

The editor works without a model or API key. For local chat, Apple Silicon is recommended. Start with Qwen3.5 2B on a smaller Mac or 4B on a Mac with at least 8 GB of memory. Setup shows download sizes and memory guidance before you choose. [See how performance was measured](docs/rust-port/PERFORMANCE.md) (in Russian).

## Install

**Already using Sage 1.x?** Go to **Settings → Updates → Check now**. If prompted, click **Update**, then **Restart** when the download is ready. Keep your existing app in place. Sage reuses your notes and settings and imports your chats. On the first launch, it removes old Whisper model files and downloads a replacement if dictation was configured. macOS may ask for microphone permission again.

**New to Sage?** Download [Sage-2.0.0.zip](https://github.com/kslive/sage/releases/download/v2.0.0/Sage-2.0.0.zip), unzip it and move **Sage.app** to **Applications**. The first launch walks you through language, notes folder, AI and voice options. The preview uses prepared examples and follows your choices.

The universal app is ad-hoc signed and has no Apple notarization. Verify the archive against the [published SHA-256](https://github.com/kslive/sage/releases/download/v2.0.0/Sage-2.0.0.zip.sha256) before opening it. If macOS blocks the first launch, review the app in **System Settings → Privacy & Security**.

```sh
shasum -a 256 ~/Downloads/Sage-2.0.0.zip
```

## Build from source

For Android, see the [build and test guide](android/README.md#build-and-test). The current Mac app lives in `rust/`. The repository includes the Kit crates, the compiled CodeMirror editor and the app resources. The Swift project at the root belongs to the 1.x generation. See the [architecture and release checks](docs/rust-port/ARCHITECTURE.md).

Use an Apple Silicon Mac with the macOS SDK, Xcode Command Line Tools, Rust 1.100 or newer via rustup, CMake and Ninja. From the repository root, build a separate development app with the following commands.

```sh
cd rust
scripts/build-app.sh --flavor dev
open "dist.noindex/Sage RS.app"
```

The first build prepares the native libraries. For the universal release, run `scripts/build-app.sh --flavor prod --universal` from a clean checkout in `rust/`. It writes `Sage.app`, the ZIP and its checksum to `dist.noindex/` without installing them.

Run the test suites from `rust/`. MLX uses a different library build for standalone tests.

```sh
kit/scripts/build-mlx.sh
export SHERPA_ONNX_LIB_DIR="$(kit/crates/kit-asr/scripts/prepare-sherpa-libs.sh | tail -n 1)"
cargo test --workspace --locked --release --features sage-eval/local
(cd kit && cargo test --workspace --locked)
scripts/release-check.sh --self-test
scripts/rehearse-ota.sh --self-test
```

## License

© 2026 Sage. All rights reserved.

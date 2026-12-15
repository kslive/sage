# Sage for Android

[Download 0.1.2](https://github.com/kslive/sage/releases/download/android-v0.1.2/Sage-Android.apk) · [SHA-256](https://github.com/kslive/sage/releases/download/android-v0.1.2/Sage-Android.apk.sha256) · [Release notes](https://github.com/kslive/sage/releases/tag/android-v0.1.2)

A standalone, local-first Markdown editor for a GitHub repository. The app contains no preset vault, model integration, chat, dictation service or bundled account. The application ID is `io.kslive.sage`. The updated app can reuse an existing on-device account and its local changes.

![Sage for Android showing an example project note](../docs/screenshots/android-tablet-en.png)

## Sign in

1. Paste a GitHub token. The app reads repository names from GitHub. It opens a single match automatically or lets you pick a repository. If the repository is missing, enter the owner and repository name manually.
2. Restrict a fine-grained token to the repository you use. Allow Contents read and write for two-way synchronization. Read-only access is enough to fetch notes. The repository needs an initial commit.
3. Sage reads the default branch and syncs notes and supported images into its own storage. No initial commit is created by signing in. The token is saved after a successful pull, encrypted with a key in Android Keystore. It is never passed to the editor or update checker.

## Editing and sync

- Tap the text to edit it in place. Switch to Markdown to see all source markup. Use the toolbar or slash menu to format text. Standard Markdown links and unambiguous wiki links can open another note. Remote images are not loaded. External web links require confirmation.
- The sidebar includes a folder tree and full-text search. On small screens the library and editor have separate screens. A path such as `Planning/Review` places a note in a folder.
- Text is stored locally first. Open **Settings → GitHub** from the library or the note menu. View local edits, compare conflicting versions, change the token and request the last five commits at the synced revision. Tap **Sync now** to sync immediately.
- **On change** waits for a pause in editing and checks for remote changes on startup or return. **5 minutes** and **Hourly** use a timer while Sage is open and catch up when you return. **Manual** keeps edits on the device until you sync. Turning auto-sync back on restores the previous interval. Local copies are kept through network errors. A note that changed on both sides must be resolved. Keep both versions to create an Android copy beside the remote file. Synchronization never force-pushes.
- Markdown is UTF-8, up to 4 MiB per note. The image cache supports PNG, JPEG, GIF and WebP up to 12 MiB each. Limits are 30,000 supported files, 96 MiB of text and 320 MiB total. Hidden paths, symlinks and unrelated files stay out of the editor. Editing and renaming operate on the selected file. Cross-file links are not rewritten.
- This is a local copy with GitHub synchronization. Clearing app storage or uninstalling removes local-only edits. Sync before removal.

## Editor preferences

The General tab switches between Russian and English and controls the Android spell-check request. Actual spelling suggestions depend on the input method and WebView. Appearance includes system, light and dark themes and five accents. Editor display changes preserve the current document and undo history. Updates are separate from note synchronization.

## Build and test

Use JDK 17, Android SDK 36 with build tools 36.0.0, Node.js and npm. Android 9 or later is supported. Build from the repository with its existing desktop editor fonts available.

```sh
cd android
./gradlew :app:testDebugUnitTest :app:assembleDebug :app:assembleDebugAndroidTest
(cd editor && npm test)
./build-local.sh
```

The editor build uses CodeMirror and Lezer. See the [editor dependency notices](editor/THIRD_PARTY_NOTICES.txt).

Debug builds use a separate `.debug` ID. The instrumented editor test uses an in-memory server, an isolated emulator, and `-e sage qa`. The optional `PublicReadTest` requires `-e publicRead true` and only performs anonymous GET requests against the public project. No token, checkout or write is required for either test.

The signed APK is `build/Sage-Android.apk`. Keep the key and password from `$XDG_DATA_HOME/sage-android/signing` (defaults to `~/.local/share/sage-android/signing`) backed up privately. For an existing keystore with alias `sage`, set `SAGE_SIGNING_FILE` and `SAGE_SIGNING_PASSWORD`. Never include credentials in a build or commit.

### Updates

The release build checks the public GitHub releases for `kslive/sage` at most once per day on foreground, with a manual check and an opt-out in settings. Only an Android tag such as `android-v0.1.3` and an asset named `Sage-Android.apk` are eligible. The update client never uses a vault token or private release links.

For a future update, increment both the build number and the three-part version. Keep the same signing key. Build locally and test the upgrade before publishing. Use a separate Android tag and mark the Android release as **not latest** (`--latest=false`) to leave the desktop release channel alone. The local build script only builds and verifies the APK. It never uploads anything.

Before handing the APK to Android, the client validates the release version, GitHub asset URL, size, SHA-256 digest, application ID, non-debuggable flag, signing certificate and increasing version code. The user must approve installation in Android. A sideloaded app may also need permission to install an update from this source. Install the official APK over an existing official build to retain your account and unsynced changes. A build signed with a different key cannot update it in place.

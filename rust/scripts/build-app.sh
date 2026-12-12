#!/usr/bin/env bash
# Builds a Sage app bundle (ARCHITECTURE.md §10, specs/03 §5/§8, specs/05 §6).
#
#   scripts/build-app.sh [--flavor dev|prod|qa-probe] [--universal] [--install] [--debug]
#                        [--allow-dirty-kit]
#
# dev (default) → rust/dist.noindex/Sage RS.app (com.sage.app.rs, URL scheme sage-rs): runs side by
#                 side with the installed Sage 1.x and never touches its data. Signed with the
#                 local «Sage RS Dev Signing» identity (created non-interactively when missing,
#                 scripts/lib/signing.sh) so microphone/keychain grants survive rebuilds.
#                 --install copies it to ~/Applications/Sage RS.app.
# prod          → rust/dist.noindex/Sage.app (com.sage.app, URL scheme sage), ad-hoc signed.
#                 The 1.1.0 signing identity is not required for the in-app update.
#                 with --universal also Sage-<v>.zip + .sha256 (the OTA feed assets, not published).
#                 Requires the tracked, unmodified Kit sources (--allow-dirty-kit: local rehearsals only)
#                 and refuses --install to protect the existing /Applications/Sage.app.
# qa-probe      → rust/dist.noindex/Sage QA Probe.app (tools/sage-qa-probe), the harness self-test app.
#
# Env: CARGO_TARGET_DIR (default rust/target/app-<flavor>), SAGE_DIST_DIR (default
# rust/dist.noindex; must be *.noindex or temp), KIT_MLX_APP_INSTALL[_X86_64] (MLX installs linked
# into bundles. By default uses or prepares the shared Kit cache).
set -euo pipefail

. "$(dirname "$0")/lib/sage.sh"
. "$SAGE_SCRIPTS/lib/signing.sh"
cd "$SAGE_RUST"

FLAVOR=dev; UNIVERSAL=0; INSTALL=0; PROFILE=release; ALLOW_DIRTY_KIT=0
while [ $# -gt 0 ]; do
  case "$1" in
    --flavor) FLAVOR="$2"; shift 2 ;;
    --universal) UNIVERSAL=1; shift ;;
    --install) INSTALL=1; shift ;;
    --debug) PROFILE=debug; shift ;;
    --allow-dirty-kit) ALLOW_DIRTY_KIT=1; shift ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d'; exit 0 ;;
    *) sage_die "unknown argument: $1" ;;
  esac
done
sage_flavor "$FLAVOR"
. "$KIT/scripts/lib/bundle.sh"

[ "$FLAVOR" = prod ] && [ "$INSTALL" = 1 ] && sage_die "refusing to install the prod flavor: it would collide with /Applications/Sage.app"

if [ "$FLAVOR" = prod ] && [ "$ALLOW_DIRTY_KIT" = 0 ]; then
  git ls-files --error-unmatch kit/Cargo.toml kit/Cargo.lock >/dev/null 2>&1 \
    || sage_die "release builds require the bundled Kit sources from a Sage checkout"
  [ -z "$(git status --porcelain -- kit/)" ] || sage_die "commit the Kit changes before building for release"
fi

if [ "$CARGO_PKG" = sage-app ]; then
  if [ -z "${SHERPA_ONNX_LIB_DIR:-}" ]; then
    SHERPA_ONNX_LIB_DIR="$("$KIT/crates/kit-asr/scripts/prepare-sherpa-libs.sh" | tail -n 1)"
    export SHERPA_ONNX_LIB_DIR
  fi
  [ -f "$SHERPA_ONNX_LIB_DIR/libonnxruntime.a" ] && [ -f "$SHERPA_ONNX_LIB_DIR/libsherpa-onnx-c-api.a" ] \
    || sage_die "missing static ASR libraries in $SHERPA_ONNX_LIB_DIR"
fi

VERSION="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
MIN_BUILD="$(sed -n 's/^min-build = \([0-9][0-9]*\).*/\1/p' Cargo.toml)"
BUILD="$(date +%s)"   # CFBundleVersion: 1.x stamp scheme, must stay above 1.1.0's
[ "$BUILD" -gt "$MIN_BUILD" ] || sage_die "CFBundleVersion $BUILD is not above $MIN_BUILD"

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SAGE_RUST/target/app-$FLAVOR}"
TARGETS=(aarch64-apple-darwin)
[ "$UNIVERSAL" = 1 ] && TARGETS+=(x86_64-apple-darwin)
PROFILE_ARGS=(); [ "$PROFILE" = release ] && PROFILE_ARGS=(--release)

# MLX install linked into app bundles (the `--app` build: no baked-in metallib path, so a bundle
# missing Contents/Resources/mlx.metallib fails here exactly as on a user's Mac).
mlx_app_install() {  # <target>
  local suffix="" override="${KIT_MLX_APP_INSTALL:-}" cache="${KIT_MLX_CACHE:-$HOME/Library/Caches/kit-rs/mlx-0.31.1}" d
  case "$1" in x86_64-*) suffix="-x86_64"; override="${KIT_MLX_APP_INSTALL_X86_64:-}" ;; esac
  for d in "$override" "$cache/mlx-install-app$suffix"; do
    [ -n "$d" ] && [ -f "$d/lib/libmlx.a" ] && { printf '%s\n' "$d"; return 0; }
  done
  echo "== no MLX --app install for $1: building the shared one (kit/scripts/build-mlx.sh)" >&2
  if [ -n "$suffix" ]; then "$KIT/scripts/build-mlx.sh" --app --x86_64 >&2; else "$KIT/scripts/build-mlx.sh" --app >&2; fi
  printf '%s\n' "$cache/mlx-install-app$suffix"
}

BINS=()
for T in "${TARGETS[@]}"; do
  rustup target add "$T" >/dev/null 2>&1 || true
  if [ "$CARGO_PKG" = sage-app ]; then
    KIT_MLX_INSTALL="$(mlx_app_install "$T")"
    export KIT_MLX_INSTALL
    echo "== $T: MLX $KIT_MLX_INSTALL"
  fi
  cargo build --locked -p "$CARGO_PKG" --bin "$CARGO_BIN" ${PROFILE_ARGS[@]+"${PROFILE_ARGS[@]}"} --target "$T" \
    ${CARGO_FEATURES[@]+"${CARGO_FEATURES[@]}"}
  BINS+=("$CARGO_TARGET_DIR/$T/$PROFILE/$CARGO_BIN")
done

DIST="${SAGE_DIST_DIR:-$SAGE_RUST/dist.noindex}"
mkdir -p "$DIST"
DIST="$(kit_physical_dir "$DIST")"
APP="$(kit_bundle_skeleton "$DIST/$APP_NAME.app")"

# Info.plist: the keys of 1.1.0's bundle (specs/03 §3) minus Xcode build metadata and the storyboard,
# the flavor's URL scheme, and the microphone text without Whisper (specs/04 §15, base English +
# en/ru InfoPlist.strings). LSEnvironment MallocSpaceEfficient=1 (deliberate, SageMemory): macOS 26's
# xzone malloc otherwise keeps every freed heap page in the footprint until memory pressure — the
# launch index build, chat streaming and a local-model load/unload left 23 / 32 / 113 MB of freed
# memory resident (mem-bench: idle 44.8 → 21.6 MB, after model unload 139 → 26 MB); cost ≈ 5–8 % on
# allocation-heavy main-thread work (palette keystroke p50 1.46 → 1.57 ms), LLM decode unchanged.
MIC_EN="Sage uses the microphone for voice input. Speech is recognized locally on your Mac."
MIC_RU="Sage использует микрофон для голосового ввода. Речь распознаётся локально на вашем Mac."
EXTRA=""
if [ "$CARGO_PKG" = sage-app ]; then
  EXTRA="	<key>CFBundleIconFile</key>
	<string>AppIcon</string>
	<key>CFBundleIconName</key>
	<string>AppIcon</string>
	<key>CFBundleURLTypes</key>
	<array>
		<dict>
			<key>CFBundleURLName</key>
			<string>$BUNDLE_ID</string>
			<key>CFBundleURLSchemes</key>
			<array>
				<string>$URL_SCHEME</string>
			</array>
		</dict>
	</array>
	<key>LSEnvironment</key>
	<dict>
		<key>MallocSpaceEfficient</key>
		<string>1</string>
	</dict>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.productivity</string>
	<key>NSHumanReadableCopyright</key>
	<string>Sage — локальный ИИ-редактор заметок.</string>
	<key>NSMicrophoneUsageDescription</key>
	<string>$MIC_EN</string>
	<key>NSSupportsAutomaticTermination</key>
	<true/>
	<key>NSSupportsSuddenTermination</key>
	<true/>"
fi
kit_bundle_info_plist "$APP" "$VERSION" "$BUILD" 15.0 "$EXTRA"
kit_bundle_lipo "$APP/Contents/MacOS/$APP_EXE" "${BINS[@]}"

# Resources (found through NSBundle.mainBundle at run time; rust/resources/ in tests).
need() {  # <path> <owner slice>
  [ -e "$1" ] || sage_die "missing $1 (produced by $2)"
}
if [ "$CARGO_PKG" = sage-app ]; then
  R="$APP/Contents/Resources"
  need resources/editor/index.html "SageEditor (W15: editor-src build)"
  need resources/icon/AppIcon.icns "SageDesign/SageShell (app icon)"
  need resources/fonts "SageDesign (W13)"
  need "$KIT/resources/mlx/mlx.metallib" "kit"
  # SHA256SUMS also carries an annotation line (not a file): check the metallib's own line only.
  ( cd "$KIT/resources/mlx" && grep '  mlx\.metallib$' SHA256SUMS | shasum -a 256 -c >/dev/null ) || sage_die "kit mlx.metallib does not match SHA256SUMS"
  ditto resources/editor "$R/editor"
  ditto resources/fonts "$R/fonts"
  cp resources/icon/AppIcon.icns "$R/"
  cp "$KIT/resources/mlx/mlx.metallib" "$R/"
  for lang in en ru; do
    mkdir -p "$R/$lang.lproj"
    if [ "$lang" = en ]; then text="$MIC_EN"; else text="$MIC_RU"; fi
    printf '"NSMicrophoneUsageDescription" = "%s";\n' "$text" > "$R/$lang.lproj/InfoPlist.strings"
    plutil -lint "$R/$lang.lproj/InfoPlist.strings" >/dev/null
  done
fi

SIGN_MODE=adhoc
case "$FLAVOR" in dev|qa-probe) SIGN_MODE=dev ;; esac
SIGN_MODE="${SAGE_SIGN:-$SIGN_MODE}"
if ! sage_sign_bundle "$APP" "$SIGN_MODE"; then
  [ "$SIGN_MODE" = dev ] || exit 1
  echo "warning: dev signing failed — falling back to ad-hoc (TCC grants will not persist)" >&2
  sage_sign_bundle "$APP" adhoc
fi

ARCHS="$(lipo -archs "$APP/Contents/MacOS/$APP_EXE")"
echo "built $APP ($VERSION build $BUILD, $FLAVOR, $PROFILE, $ARCHS, $(du -sh "$APP" | cut -f1))"

if [ "$FLAVOR" = prod ]; then
  if [ "$UNIVERSAL" = 1 ]; then
    kit_bundle_release_zip "$APP" "$DIST/Sage-$VERSION.zip"
  else
    echo "note: prod without --universal: no release zip (1.1.0 is universal; an arm64-only zip would brick Intel installs)" >&2
  fi
fi

if [ "$INSTALL" = 1 ]; then
  [ "$FLAVOR" = dev ] || sage_die "--install is for the dev flavor only"
  kit_bundle_install "$APP" "$HOME/Applications"
fi

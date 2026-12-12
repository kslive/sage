# shellcheck shell=bash
# kit scripts/lib/bundle.sh — app-bundle mechanics + LaunchServices/Spotlight hygiene + the shared
# launch lock for kit apps. Sourced (bash 3.2 compatible), never executed. Ported from ember-rs
# rust/scripts/build-app.sh / live-qa.sh / mem-bench.sh; app identity comes from the caller.
#
# Usage (from the app's own scripts, e.g. sage-rs/rust/scripts/build-app.sh):
#
#   APP_NAME="Sage RS"              # bundle name = CFBundleName/DisplayName/Executable (required)
#   BUNDLE_ID="com.sage.app.rs"     # CFBundleIdentifier (required)
#   APP_EXE="Sage RS"               # optional, default $APP_NAME (Contents/MacOS/<exe>)
#   APP_SLUG="sage"                 # optional, default: first word of $APP_NAME, lowercased
#   LAUNCH_LOCK="/tmp/sage-rs-launch.lock"   # optional, default /tmp/$APP_SLUG-rs-launch.lock
#   PROTECTED_BUNDLE_IDS="com.sage.app"      # optional: the owner's installed app ids — never
#                                            # built over, installed over or launched
#   source "$KIT/scripts/lib/bundle.sh"
#
#   app="$(kit_bundle_skeleton "$DIST/$APP_NAME.app")"     # DIST must be *.noindex or temp
#   kit_bundle_info_plist "$app" 2.0.0 200 14.4 "$EXTRA_PLIST_XML"
#   cp target/release/sage "$app/Contents/MacOS/$APP_EXE"  # or kit_bundle_lipo for universal
#   kit_bundle_sign "$app" "$(kit_dev_sign_identity 'Sage RS Dev Signing')"
#   kit_bundle_release_zip "$app" "$DIST/Sage-2.0.0.zip"   # + .sha256 sidecar (OTA feed asset)
#   kit_bundle_dmg "$app" "$DIST/Sage_2.0.0_aarch64.dmg" "Sage 2.0.0"
#   kit_bundle_install "$app" "$HOME/Applications"         # dev flavor only, refuses protected ids
#
#   kit_app_copy "$app" "$RUN"; copy="$KIT_APP_COPY"   # a throwaway copy: unregistered + deleted by
#   trap kit_cleanup_app_copies EXIT                     #   kit_cleanup_app_copies (lessons rule 4)
#   kit_with_launch_lock cmd args…          # one live copy machine-wide (lessons rule 2)
#
# Hygiene rules enforced here: every .app this lib creates lives under a `*.noindex` directory or
# the system temp dir (Spotlight never indexes it), copies are `lsregister -u`'d and deleted on
# cleanup, protected (owner) bundle ids are refused.

[ -n "${KIT_LIB_BUNDLE_SH:-}" ] && return 0
KIT_LIB_BUNDLE_SH=1

KIT_LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
KIT_APP_COPIES=()

kit_die() {
  echo "error: $*" >&2
  exit 2
}

# kit_require_vars NAME… — every named variable is set and non-empty.
kit_require_vars() {
  local v
  for v in "$@"; do
    eval "[ -n \"\${$v:-}\" ]" || kit_die "$v must be set before sourcing kit scripts/lib (see the usage header)"
  done
}

# Validates the app identity and fills the optional defaults (idempotent).
kit_app_config() {
  kit_require_vars APP_NAME BUNDLE_ID
  APP_EXE="${APP_EXE:-$APP_NAME}"
  APP_SLUG="${APP_SLUG:-$(printf '%s' "$APP_NAME" | awk '{print tolower($1)}')}"
  LAUNCH_LOCK="${LAUNCH_LOCK:-/tmp/$APP_SLUG-rs-launch.lock}"
  PROTECTED_BUNDLE_IDS="${PROTECTED_BUNDLE_IDS:-}"
  kit_refuse_protected "$BUNDLE_ID"
}

# kit_refuse_protected <bundle id> — dies when the id is one of $PROTECTED_BUNDLE_IDS.
kit_refuse_protected() {
  local p
  for p in ${PROTECTED_BUNDLE_IDS:-}; do
    [ "$1" = "$p" ] && kit_die "bundle id $1 is protected (the owner's app): refusing"
  done
  return 0
}

# kit_physical_dir <dir> — absolute physical path of an existing directory.
kit_physical_dir() {
  (cd "$1" && pwd -P)
}

# kit_is_unindexed_path <path> — the path (existing or not) is under a `*.noindex` component or
# the system temp dir.
kit_is_unindexed_path() {
  local p="$1" tmp
  case "$p" in /*) ;; *) p="$(pwd -P)/$p" ;; esac
  case "/$p/" in */*.noindex/*) return 0 ;; esac
  for tmp in "${TMPDIR:-/tmp}" /tmp /private/tmp /private/var/folders /var/folders; do
    tmp="${tmp%/}"
    case "$p/" in "$tmp"/*) return 0 ;; esac
    [ -d "$tmp" ] && case "$p/" in "$(kit_physical_dir "$tmp")"/*) return 0 ;; esac
  done
  return 1
}

# kit_require_unindexed <path> — dies unless kit_is_unindexed_path (KIT_ALLOW_INDEXED=1 overrides,
# e.g. for a release dist dir that is deleted right after upload).
kit_require_unindexed() {
  [ "${KIT_ALLOW_INDEXED:-0}" = 1 ] && return 0
  kit_is_unindexed_path "$1" || kit_die "$1 is indexed by Spotlight: put app bundles under a *.noindex dir or \$TMPDIR"
}

# kit_unregister_app <app> — removes the bundle from LaunchServices and deletes it.
kit_unregister_app() {
  [ -d "$1" ] || return 0
  "$KIT_LSREGISTER" -u "$1" >/dev/null 2>&1 || true
  rm -rf "$1"
}

# kit_app_copy <src.app> <dest dir> — ditto copy into an unindexed dir, remembered for
# kit_cleanup_app_copies; sets KIT_APP_COPY to the copy's path (no command substitution: the
# copy must be remembered by this shell).
kit_app_copy() {
  local src="$1" dest
  [ -d "$src" ] || kit_die "no app bundle at $src"
  mkdir -p "$2"
  dest="$(kit_physical_dir "$2")/$(basename "$src")"
  kit_require_unindexed "$dest"
  rm -rf "$dest"
  KIT_APP_COPIES+=("$dest")
  ditto "$src" "$dest"
  KIT_APP_COPY="$dest"
}

# Unregisters and deletes every kit_app_copy of this shell (EXIT trap).
kit_cleanup_app_copies() {
  local a
  for a in ${KIT_APP_COPIES[@]+"${KIT_APP_COPIES[@]}"}; do
    kit_unregister_app "$a"
  done
  KIT_APP_COPIES=()
}

# kit_bundle_id_of <app> — CFBundleIdentifier of a bundle.
kit_bundle_id_of() {
  /usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$1/Contents/Info.plist"
}

# kit_bundle_skeleton <path/Name.app> — fresh Contents/{MacOS,Resources} under an unindexed dir;
# prints the bundle path.
kit_bundle_skeleton() {
  kit_app_config
  kit_require_unindexed "$1"
  rm -rf "$1"
  mkdir -p "$1/Contents/MacOS" "$1/Contents/Resources"
  printf 'APPL????' > "$1/Contents/PkgInfo"
  printf '%s\n' "$1"
}

# kit_bundle_info_plist <app> <version> <build> <min macOS> [extra <key>…</key><value> XML]
# — Info.plist with the keys Xcode writes for an AppKit app (name/exe/id from the config) plus the
# app's own extra keys (usage descriptions, icon, category, copyright, …); linted.
kit_bundle_info_plist() {
  kit_app_config
  local app="$1" version="$2" build="$3" min_os="$4" extra="${5:-}"
  cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>$APP_NAME</string>
	<key>CFBundleExecutable</key>
	<string>$APP_EXE</string>
	<key>CFBundleIdentifier</key>
	<string>$BUNDLE_ID</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>$APP_NAME</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>$version</string>
	<key>CFBundleSupportedPlatforms</key>
	<array>
		<string>MacOSX</string>
	</array>
	<key>CFBundleVersion</key>
	<string>$build</string>
	<key>LSMinimumSystemVersion</key>
	<string>$min_os</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrincipalClass</key>
	<string>NSApplication</string>
$extra
</dict>
</plist>
PLIST
  plutil -lint "$app/Contents/Info.plist" >/dev/null
}

# kit_bundle_lipo <out> <bin>… — one binary (copied) or a universal one (lipo -create).
kit_bundle_lipo() {
  local out="$1"; shift
  if [ $# -gt 1 ]; then lipo -create "$@" -output "$out"; else cp "$1" "$out"; fi
}

# kit_dev_sign_identity <certificate name> — the name when that code-signing identity exists in
# the keychain (stable designated requirement: TCC grants survive rebuilds), else `-` (ad-hoc).
kit_dev_sign_identity() {
  if security find-identity -p codesigning 2>/dev/null | grep -q "\"$1\""; then printf '%s\n' "$1"; else echo -; fi
}

# kit_bundle_sign <app> [identity] — clears xattrs, signs deep (nested helpers too) without
# hardened runtime (ad-hoc `-` by default), verifies strictly.
kit_bundle_sign() {
  local app="$1" id="${2:--}"
  xattr -cr "$app"
  codesign --force --deep --sign "$id" "$app"
  codesign --verify --deep --strict "$app"
  echo "signed $app with: $([ "$id" = - ] && echo ad-hoc || echo "$id")"
}

# Bundle resources and signatures are regular files. Omit build-machine
# metadata and AppleDouble entries from the archive and hash the final zip.
kit_bundle_release_zip() {
  local app="$1" zip="$2"
  rm -f "$zip" "$zip.sha256"
  ( cd "$(dirname "$app")" && ditto -c -k --norsrc --noextattr --keepParent "$(basename "$app")" "$zip" )
  shasum -a 256 "$zip" | awk '{print $1}' > "$zip.sha256"
  echo "zip $zip sha256=$(cat "$zip.sha256") (not published)"
}

# kit_bundle_dmg <app> <dmg> <volume name> — manual-install DMG (app + /Applications link).
kit_bundle_dmg() {
  local app="$1" dmg="$2" vol="$3" stage
  stage="$(mktemp -d)"
  ditto "$app" "$stage/$(basename "$app")"
  ln -s /Applications "$stage/Applications"
  hdiutil create -volname "$vol" -srcfolder "$stage" -ov -format UDZO "$dmg" >/dev/null
  kit_unregister_app "$stage/$(basename "$app")"
  rm -rf "$stage"
  echo "dmg $dmg"
}

# kit_bundle_install <app> <dest dir> — copies a DEV build into <dest dir> (e.g. ~/Applications);
# refuses protected bundle ids and a running copy at the destination.
kit_bundle_install() {
  local app="$1" dest
  dest="$2/$(basename "$app")"
  kit_refuse_protected "$(kit_bundle_id_of "$app")"
  if pgrep -f "$dest/Contents/MacOS/" >/dev/null 2>&1; then
    echo "$dest is running — quit it first" >&2
    return 1
  fi
  mkdir -p "$2"
  rm -rf "$dest"
  ditto "$app" "$dest"
  echo "installed $dest"
}

# kit_with_launch_lock <cmd> [args…] — runs the command under the machine-wide launch lock
# (`/usr/bin/lockf -k $LAUNCH_LOCK`): one live app copy at a time across agents. Nested calls
# (KIT_LAUNCH_LOCKED=1) run the command directly.
kit_with_launch_lock() {
  kit_app_config
  if [ -n "${KIT_LAUNCH_LOCKED:-}" ]; then
    "$@"
  else
    echo "== waiting for $LAUNCH_LOCK" >&2
    KIT_LAUNCH_LOCKED=1 /usr/bin/lockf -k "$LAUNCH_LOCK" "$@"
  fi
}

# kit_hold_launch_lock <marker dir> — takes the launch lock for the rest of this shell's life
# (a background lockf holder that exits with the shell) and returns once it is held.
kit_hold_launch_lock() {
  kit_app_config
  [ -n "${KIT_LAUNCH_LOCKED:-}" ] && return 0
  local marker="$1/.launch-locked"
  rm -f "$marker"
  /usr/bin/lockf -k "$LAUNCH_LOCK" /bin/sh -c "touch '$marker'; while kill -0 $$ 2>/dev/null; do sleep 1; done" &
  echo "== waiting for $LAUNCH_LOCK" >&2
  while [ ! -e "$marker" ]; do sleep 1; done
  KIT_LAUNCH_LOCKED=1
  export KIT_LAUNCH_LOCKED
}

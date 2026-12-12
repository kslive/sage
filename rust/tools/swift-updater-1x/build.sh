#!/usr/bin/env bash
# Build swift-updater-1x: the REAL Sage 1.x updater code of a release tag compiled with swiftc (see main.swift).
#
#   tools/swift-updater-1x/build.sh --out <dir> [--ref v1.1.0] [--repo <sage-rs checkout>]
#
# Sources come from `git show <ref>:Projects/…` (read-only; independent of the working tree) and must match
# sources.lock. Only `UpdateService.swift` is patched, at exactly two places inside `arm(stagedAppPath:relaunch:)`
# (swap destination dir and relaunch opener → Rehearsal1x.*); each substitution must apply exactly once, and the
# unified diff is written to <out>/patch.diff as evidence. Prints the binary path on success.
set -euo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$HERE/../../.." && pwd)"
REF="v1.1.0"
OUT=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --ref) REF="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --repo) REPO="$2"; shift 2 ;;
    -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
    *) echo "build.sh: unknown argument $1" >&2; exit 2 ;;
  esac
done
[[ -n "$OUT" ]] || { echo "build.sh: --out <dir> is required" >&2; exit 2; }
command -v swiftc >/dev/null || { echo "build.sh: swiftc not found (Command Line Tools)" >&2; exit 1; }

SRC="$OUT/src"
LIB="$OUT/lib"
rm -rf "$SRC" "$LIB"
mkdir -p "$SRC" "$LIB"

FILES=(
  CoreKit/Sources/CoreKit.swift
  CoreKit/Sources/Domain/UpdateModels.swift
  CoreKit/Sources/Protocols/Services.swift
  UpdateService/Sources/UpdateService.swift
)
grep -q "^$REF " "$HERE/sources.lock" || { echo "build.sh: $REF is not a 1.x release listed in sources.lock" >&2; exit 1; }
for f in "${FILES[@]}"; do
  dst="$SRC/$(basename "$f")"
  git -C "$REPO" show "$REF:Projects/$f" > "$dst"
  want="$(awk -v r="$REF" -v p="$f" '$1 == r && $3 == p { print $2 }' "$HERE/sources.lock")"
  got="$(shasum -a 256 "$dst" | cut -c1-64)"
  if [[ "$want" != "$got" ]]; then
    echo "build.sh: $REF:Projects/$f has sha $got, sources.lock says ${want:-<missing>}" >&2
    exit 1
  fi
done

python3 - "$SRC" <<'PY'
import pathlib, sys
src = pathlib.Path(sys.argv[1])

# CoreKit module needs only the OTA part of Services.swift (the rest references the whole app domain).
services = (src / "Services.swift").read_text()
marker = "// MARK: - OTA updates"
if services.count(marker) != 1:
    sys.exit(f"build.sh: expected one '{marker}' in Services.swift, found {services.count(marker)}")
(src / "ServicesOTA.swift").write_text("import Foundation\n\n" + services[services.index(marker):])
(src / "Services.swift").unlink()

service = src / "UpdateService.swift"
text = service.read_text()
patches = [
    ('let dst = "/Applications/\\(CoreKit.appName).app"',
     'let dst = Rehearsal1x.applicationsDir + "/\\(CoreKit.appName).app"'),
    ('let openLine = relaunch ? "/usr/bin/open \\"\\(dst)\\"" : ""',
     'let openLine = relaunch ? "\\"\\(Rehearsal1x.opener)\\" \\"\\(dst)\\"" : ""'),
]
for old, new in patches:
    n = text.count(old)
    if n != 1:
        sys.exit(f"build.sh: patch anchor found {n}× (want 1): {old}")
    text = text.replace(old, new)
code = [l for l in text.splitlines() if not l.lstrip().startswith("//")]
if any("/Applications" in l or "/usr/bin/open" in l for l in code):
    sys.exit("build.sh: UpdateService.swift code still references /Applications or /usr/bin/open after patching")
(src / "UpdateService.rehearsal.swift").write_text(text)
service.rename(src / "UpdateService.original.swift")
PY

diff -u "$SRC/UpdateService.original.swift" "$SRC/UpdateService.rehearsal.swift" > "$OUT/patch.diff" || true

# Same language mode as the 1.x Tuist build (Module.swift: SWIFT_VERSION 5.0), optimised like a release build.
swiftc -swift-version 5 -O -parse-as-library -module-name CoreKit \
  -emit-library -static -emit-module -emit-module-path "$LIB/CoreKit.swiftmodule" -o "$LIB/libCoreKit.a" \
  "$SRC/CoreKit.swift" "$SRC/UpdateModels.swift" "$SRC/ServicesOTA.swift"
cp "$HERE/main.swift" "$SRC/main.swift"
swiftc -swift-version 5 -O -module-name SageUpdater1x -I "$LIB" -L "$LIB" -lCoreKit \
  "$SRC/UpdateService.rehearsal.swift" "$SRC/main.swift" -o "$OUT/swift-updater-1x"
echo "$REF" > "$OUT/REF"
echo "$OUT/swift-updater-1x"

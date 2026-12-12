#!/usr/bin/env bash
# Captures the SwiftUI animation scenarios (offscreen window, activation policy prohibited) with a scratch home.
# Usage: run.sh [outdir] [filter[,filter…]]   (outdir default: rust/target/swiftui-ref-sage-anim/frames)
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
OUT="${OUT:-$ROOT/rust/target/swiftui-ref-sage-anim}"
DEST="${1:-$OUT/frames}"
SCRATCH="$(mktemp -d "${TMPDIR:-/tmp}/sage-ref-anim-home.XXXXXX")"
trap 'rm -rf "$SCRATCH"' EXIT
CFFIXED_USER_HOME="$SCRATCH" HOME="$SCRATCH" "$OUT/swiftui-ref-sage-anim" capture "$DEST" "${@:2}"

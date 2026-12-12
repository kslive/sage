#!/usr/bin/env bash
# Animation ground truth for sage-design (W13): the ORIGINAL Sage 1.1.0 DesignSystem + CoreKit (modules built by
# ../swiftui-ref-sage/build.sh, rebuilt here when missing) and AppShellFeature ToastView/ToastCenter, hosted in an
# offscreen NSHostingView and sampled every display frame. Scenario contract: Sources/Scenarios.swift ⇄
# rust/tools/sage-visual-diff/src/anim.rs. Capture with run.sh.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
PROJ="$ROOT/Projects"
REF_OUT="${REF_OUT:-$ROOT/rust/target/swiftui-ref-sage}"
OUT="${OUT:-$ROOT/rust/target/swiftui-ref-sage-anim}"
MOD="$REF_OUT/modules"
mkdir -p "$OUT"
if [[ ! -f "$MOD/libDesignSystem.a" ]]; then OUT="$REF_OUT" bash "$HERE/../swiftui-ref-sage/build.sh"; fi
swiftc -O -parse-as-library -suppress-warnings -I "$MOD" -L "$MOD" -lDesignSystem -lCoreKit \
    "$PROJ/AppShellFeature/Sources/ToastView.swift" "$PROJ/AppShellFeature/Sources/ToastCenter.swift" \
    "$HERE/../swiftui-ref-sage/Sources/Fonts.swift" \
    "$HERE"/Sources/*.swift -o "$OUT/swiftui-ref-sage-anim"
echo "built $OUT/swiftui-ref-sage-anim"

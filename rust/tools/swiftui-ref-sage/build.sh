#!/usr/bin/env bash
# SwiftUI ground truth for sage-design (W13), Command Line Tools only (no Xcode).
# Compiles the ORIGINAL Sage 1.1.0 sources — Projects/CoreKit and Projects/DesignSystem as static modules
# `CoreKit` / `DesignSystem`, plus AppShellFeature's ToastView/ToastCenter — with the case registry in Sources/.
# Forced-state replicas (hover, loop phases) live in Sources/Forced.swift: the original bodies with their
# private @State replaced by a constant, because ImageRenderer renders one frame without events.
#
#   bash rust/tools/swiftui-ref-sage/build.sh            -> $OUT/swiftui-ref-sage (default rust/target/swiftui-ref-sage)
#   $OUT/swiftui-ref-sage render <outdir> [name-filter]  -> <outdir>/<case>.png (scale 2, sRGB) + manifest.json
#   $OUT/swiftui-ref-sage probe                          -> prints ImageRenderer facts the Rust snapshot relies on
# Fonts: rust/resources/fonts (6 OTFs; override with SAGE_FONTS=<dir>), verified by PostScript name.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../.." && pwd)"
PROJ="$ROOT/Projects"
OUT="${OUT:-$ROOT/rust/target/swiftui-ref-sage}"
MOD="$OUT/modules"
mkdir -p "$OUT" "$MOD"
if [[ -z "${REUSE_MODULES:-}" || ! -f "$MOD/libDesignSystem.a" ]]; then
swiftc -O -parse-as-library -emit-module -emit-library -static -suppress-warnings -module-name CoreKit \
    -emit-module-path "$MOD/CoreKit.swiftmodule" $(find "$PROJ/CoreKit/Sources" -name '*.swift') \
    -o "$MOD/libCoreKit.a"
swiftc -O -parse-as-library -emit-module -emit-library -static -suppress-warnings -module-name DesignSystem -I "$MOD" \
    -emit-module-path "$MOD/DesignSystem.swiftmodule" $(find "$PROJ/DesignSystem/Sources" -name '*.swift') \
    -o "$MOD/libDesignSystem.a"
fi
# Absolute source paths so `#filePath` in Fonts.swift locates rust/resources/fonts at runtime.
swiftc -O -parse-as-library -suppress-warnings -I "$MOD" -L "$MOD" -lDesignSystem -lCoreKit \
    "$PROJ/AppShellFeature/Sources/ToastView.swift" "$PROJ/AppShellFeature/Sources/ToastCenter.swift" \
    "$PROJ/MarkdownService/Sources/MarkdownService.swift" \
    "$HERE"/Sources/*.swift -o "$OUT/swiftui-ref-sage"
echo "built $OUT/swiftui-ref-sage"

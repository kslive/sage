#!/bin/sh
# Regenerates sage-core's Swift-oracle fixtures with the system Swift toolchain (Command Line Tools):
#   tests/fixtures/secret_file_names.json  — Foundation `addingPercentEncoding(withAllowedCharacters: .alphanumerics)`
#   tests/fixtures/chats_v1.json            — 1.1.0 `ChatModels.swift` + `JSONEncoder()` defaults
# Synthetic data only. Usage: sh rust/crates/sage-core/gen/swift_fixtures.sh
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
CRATE=$(dirname "$HERE")
REPO=$(cd "$CRATE/../../.." && pwd)
OUT="$CRATE/tests/fixtures"
WORK=$(mktemp -d "${TMPDIR:-/tmp}/sage-core-swift.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
mkdir -p "$OUT"

swiftc -O -o "$WORK/secret_file_names" "$HERE/swift/secret_file_names.swift"
"$WORK/secret_file_names" > "$OUT/secret_file_names.json"

mkdir -p "$WORK/chats"
cp "$HERE/swift/chats_v1_fixture.swift" "$WORK/chats/main.swift"
swiftc -O -o "$WORK/chats_v1" "$REPO/Projects/CoreKit/Sources/Domain/ChatModels.swift" "$WORK/chats/main.swift"
"$WORK/chats_v1" > "$OUT/chats_v1.json"

swiftc --version 2>&1 | head -1 > "$OUT/SWIFT_VERSION"
sw_vers -productVersion >> "$OUT/SWIFT_VERSION"
echo "fixtures written to $OUT"

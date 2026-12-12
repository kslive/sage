#!/bin/sh
# Regenerates rust/tests/fixtures/chats/chats-{1.0.x,1.1.0}.json with Sage 1.1.0's Swift Codable models.
# Needs swiftc (Command Line Tools). Writes only into the fixtures dir and a temp build dir.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../../../.." && pwd)
out="$repo/rust/tests/fixtures/chats"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$out"
swiftc -O -o "$tmp/gen" "$repo/Projects/CoreKit/Sources/Domain/ChatModels.swift" "$here/main.swift"
"$tmp/gen" "$out"
# An undecodable file (truncated JSON) for the "import nothing, keep the file" path.
head -c 200 "$out/chats-1.1.0.json" > "$out/chats-undecodable.json"
ls -l "$out"

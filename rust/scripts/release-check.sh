#!/usr/bin/env bash
# Pre-publish gate for a Sage release (ARCHITECTURE.md §9, specs/03 §5): every rule the 2.0 release must satisfy so
# that Sage 1.0.0–1.1.0 clients install it. Exit 1 on any FAIL.
#
#   scripts/release-check.sh --version 2.0.0 --body notes.md \
#       --asset dist.noindex/Sage-2.0.0.zip --asset dist.noindex/Sage-2.0.0.zip.sha256 \
#       [--release-json draft.json] [--helper-release-json tinyasr.json] [--no-swift] [--json report.json]
#   scripts/release-check.sh --self-test        # rule cross-checks + negative cases on a synthetic bundle
#
# Rules (ids in the output): the 1.x checksum trap — the first [a-fA-F0-9]{64} run anywhere in the body must be the
# zip SHA-256 (body.1x-checksum, cross-checked with the compiled 1.1.0 UpdateLogic: body.1x-swift), exactly one
# standalone hash (body.hex-run-length, body.single-hex-run), 2.x rule agreement (body.2x-checksum); one .zip and one
# .sha256 asset (assets.*), sidecar == zip (sidecar.matches-zip); one Sage.app in a ditto zip (zip.*); Info.plist
# identity/version/build/min-OS/URL scheme/mic text/LSEnvironment MallocSpaceEfficient=1 (plist.*); universal Mach-O (binary.*); valid seal (seal);
# no quarantine (xattr.*); the release as seen by every shipped 1.x updater among the recorded kslive/sage releases,
# re-implemented and compiled (feed.1x[*], feed.1x-swift[*]) and by 2.x (feed.2x); release object (release.*);
# TinyASR helper prerelease (helper.*).
set -euo pipefail
exec python3 "$(cd "$(dirname "$0")" && pwd)/ota_rules.py" release-check "$@"

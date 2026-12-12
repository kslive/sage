#!/usr/bin/env bash
# OTA rehearsal: the REAL Sage 1.x updater code (tools/swift-updater-1x: v1.0.x and v1.1.0 UpdateModels.swift +
# UpdateService.swift compiled with swiftc) installs a candidate zip from a mock feed (candidate on top of the recorded
# kslive/sage releases, assets served from 127.0.0.1) into a temp «Applications» dir with a temp home. Exit 1 on any FAIL.
#
#   scripts/rehearse-ota.sh --zip dist.noindex/Sage-2.0.0.zip [--body notes.md] [--sha256 Sage-2.0.0.zip.sha256]
#       [--from 1.0.x,1.1.0] [--mode quit,restart] [--scenario ok|sidecar|trap|prerelease|all] [--keep] [--launch]
#   scripts/rehearse-ota.sh --self-test         # all scenarios × updater variants × modes on a synthetic bundle
#
# Per run: check (UA Sage-Updater, per_page=20) → download + verify → ditto staging in <temp home>/Library/Application
# Support/Sage/PendingUpdate → pending keys (in memory) → applyPendingOnQuit (quit) or applyOnQuit(relaunch) (restart)
# → the 1.x swap helper replaces <temp>/Applications/Sage.app after the process exits. Checked: swap result, bundle
# identity, seal, quarantine, relaunch line, asset requests, no other network, and that /Applications/Sage.app and
# ~/Library/Application Support/Sage/PendingUpdate stay untouched. --launch runs the installed temporary
# copy with two private homes and scratch defaults. The temporary directory is removed unless --keep.
set -euo pipefail
exec python3 "$(cd "$(dirname "$0")" && pwd)/ota_rules.py" rehearse "$@"

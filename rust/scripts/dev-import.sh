#!/usr/bin/env bash
# Copies the owner's installed Sage 1.x data into the side-by-side dev build «Sage RS»
# (specs/03 §8, WORK.md W20). The originals are only read; --verify (default) proves it.
#
#   scripts/dev-import.sh [--snapshot-only] [--home <dir>] [--vault <dir>] [--no-verify]
#
# 1. Snapshot (tools/sage-dev-import `snapshot`, read-only) → $SAGE_LAB/SageQA/snapshot.noindex
#    (replaced atomically; also the seed of scripts/live-qa.sh and scripts/mem-bench.sh):
#      Vault/<name>/            APFS clone of the vault named by com.sage.app's sage.vault.path
#                               (or --vault), its git remotes removed — nothing can reach the
#                               owner's repository
#      Caches/models/…          APFS clones of the 1.x LLM snapshots (+ TinyASR/GigaAM if any)
#      AppSupport/chats.json    consistent copy (stable size/mtime, valid JSON)
#      AppSupport/Secrets/      DeepSeek/GLM key re-encrypted with the dev salt (git tokens never)
#      defaults.plist           com.sage.app filtered: no vault bookmark/path, git, updater, build
#                               stamp, tombstones, AppKit window state
# 2. Install (unless --snapshot-only; `install`) into <home> (default $HOME):
#      ~/Library/Application Support/Sage RS   rebuilt: chats.json (vault paths → the clone),
#                                              Secrets, Vault.noindex/<name> (the clone)
#      ~/Library/Caches/Sage RS/models/…       model clones (existing ones kept)
#      defaults com.sage.app.rs                replaced by defaults.plist + sage.vault.path = the
#                                              clone, sage.git.autosync = false
#    The owner's real vault is never the dev vault.
# 3. Verify (default): SHA-256 manifest of every file under ~/Library/Application Support/Sage and
#    the vault (incl. .git) + the com.sage.app plist and `defaults export` before/after →
#    $SAGE_LAB/SageQA/imports/<time>/; any difference fails the run (if the owner's Sage was
#    running it may have written itself — reported).
set -euo pipefail

. "$(dirname "$0")/lib/sage.sh"
cd "$SAGE_RUST"

SNAPSHOT_ONLY=0; HOME_DST="$HOME"; VAULT=""; VERIFY=1
while [ $# -gt 0 ]; do
  case "$1" in
    --snapshot-only) SNAPSHOT_ONLY=1; shift ;;
    --home) HOME_DST="$2"; shift 2 ;;
    --vault) VAULT="$2"; shift 2 ;;
    --no-verify) VERIFY=0; shift ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d'; exit 0 ;;
    *) sage_die "unknown argument: $1" ;;
  esac
done

[ -z "$(sage_running "Sage RS")" ] || sage_die "Sage RS is running — quit it first (the import replaces its data)"
if [ -z "$VAULT" ]; then
  VAULT="$(defaults read "$SAGE_PROD_DOMAIN" sage.vault.path 2>/dev/null || true)"
  [ -n "$VAULT" ] || sage_die "com.sage.app has no sage.vault.path; pass --vault <dir>"
fi
[ -d "$VAULT" ] || sage_die "vault $VAULT does not exist"
VAULT="$(cd "$VAULT" && pwd -P)"
SNAP="$SAGE_SNAPSHOT_DEFAULT"
RUN="$QA_LAB/imports/$(date +%Y%m%d-%H%M%S)"
mkdir -p "$RUN"

manifest() {  # <out file>
  local root
  {
    for root in "$SAGE_PROD_SUPPORT" "$VAULT"; do
      [ -d "$root" ] || continue
      ( cd "$root" && find . -type f -print0 | LC_ALL=C sort -z | xargs -0 shasum -a 256 | sed "s|  \./|  $root/|" )
    done
    local plist="$HOME/Library/Preferences/$SAGE_PROD_DOMAIN.plist"
    [ -f "$plist" ] && echo "$(shasum -a 256 "$plist" | cut -d' ' -f1)  $plist"
    echo "$(defaults export "$SAGE_PROD_DOMAIN" - 2>/dev/null | shasum -a 256 | cut -d' ' -f1)  defaults export $SAGE_PROD_DOMAIN"
  } > "$1"
}

PROD_RUNNING="$(sage_running Sage)"
if [ "$VERIFY" = 1 ]; then
  echo "== manifest before ($SAGE_PROD_SUPPORT, $VAULT, $SAGE_PROD_DOMAIN)"
  manifest "$RUN/before.sha256"
fi

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SAGE_RUST/target/dev-tools}"
cargo build --quiet --release -p sage-dev-import 2>&1 | grep -v "unused workspace\|consider removing\|^ *|\|^ *-->\|^\s*= note\|^$\|^[0-9]* |\|manifest) generated" >&2 || true
TOOL="$CARGO_TARGET_DIR/release/sage-dev-import"
[ -x "$TOOL" ] || sage_die "sage-dev-import did not build"

echo "== snapshot → $SNAP"
NEW="${SNAP%.noindex}-next.noindex"; OLD="${SNAP%.noindex}-old.noindex"
rm -rf "$NEW"
"$TOOL" snapshot --out "$NEW" --vault "$VAULT" | tee "$RUN/snapshot.log"
rm -rf "$OLD"
if [ -d "$SNAP" ]; then mv "$SNAP" "$OLD"; fi
mv "$NEW" "$SNAP"
rm -rf "$OLD"

if [ "$SNAPSHOT_ONLY" = 0 ]; then
  echo "== install → $HOME_DST (Sage RS)"
  "$TOOL" install --from "$SNAP" --home "$HOME_DST" | tee "$RUN/install.log"
  DEV_VAULT="$(sed -n 's/^vault=//p' "$RUN/install.log")"
  [ -d "$DEV_VAULT" ] || sage_die "install reported no vault clone"
  case "$DEV_VAULT" in "$VAULT"|"$VAULT"/*) sage_die "refusing: the dev vault resolved to the owner's vault" ;; esac
  # cfprefsd ignores a temp HOME: --home only redirects files; the dev domain is always written.
  [ "$SAGE_DEV_DOMAIN" != "$SAGE_PROD_DOMAIN" ] || sage_die "dev domain equals the prod domain"
  defaults delete "$SAGE_DEV_DOMAIN" >/dev/null 2>&1 || true
  defaults import "$SAGE_DEV_DOMAIN" "$SNAP/defaults.plist"
  defaults write "$SAGE_DEV_DOMAIN" sage.vault.path -string "$DEV_VAULT"
  defaults write "$SAGE_DEV_DOMAIN" sage.git.autosync -bool false
  echo "defaults $SAGE_DEV_DOMAIN: $(defaults export "$SAGE_DEV_DOMAIN" - | grep -c '<key>') key(s), sage.vault.path = $DEV_VAULT"
fi

if [ "$VERIFY" = 1 ]; then
  echo "== manifest after"
  manifest "$RUN/after.sha256"
  if diff -u "$RUN/before.sha256" "$RUN/after.sha256" > "$RUN/diff.txt"; then
    rm -f "$RUN/diff.txt"
    echo "verify: originals byte-identical ($(wc -l < "$RUN/before.sha256" | tr -d ' ') entries) → $RUN"
  else
    echo "verify: the originals CHANGED during the import — $RUN/diff.txt" >&2
    [ -n "$PROD_RUNNING$(sage_running Sage)" ] && echo "        (the owner's Sage was running and may have written itself)" >&2
    exit 1
  fi
fi

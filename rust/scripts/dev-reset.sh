#!/usr/bin/env bash
# Resets the side-by-side dev build «Sage RS» to a fresh install (onboarding starts again).
#
#   scripts/dev-reset.sh [--keep-models] [--home <dir>]
#
# Removes ONLY Sage RS state (every path must name the dev app or its bundle id):
#   ~/Library/Application Support/Sage RS     chats, sessions, Secrets, the dev vault clone (Vault.noindex)
#   ~/Library/Caches/Sage RS                  models (kept with --keep-models), caches
#   ~/Library/Caches/com.sage.app.rs, ~/Library/HTTPStorages/com.sage.app.rs,
#   ~/Library/WebKit/com.sage.app.rs, ~/Library/Saved Application State/com.sage.app.rs.savedState,
#   ~/Library/Logs/Sage RS
#   defaults domain com.sage.app.rs (only with the real home: cfprefsd ignores a temp HOME)
# Never touches the installed Sage (com.sage.app, …/Sage, the owner's vault), the lab snapshot or the
# dev signing identity. TCC grants / the login item of Sage RS are left to the system.
# Afterwards scripts/dev-import.sh brings the owner's data back (or launch Sage RS for onboarding).
set -euo pipefail

. "$(dirname "$0")/lib/sage.sh"

KEEP_MODELS=0; H="$HOME"
while [ $# -gt 0 ]; do
  case "$1" in
    --keep-models) KEEP_MODELS=1; shift ;;
    --home) H="$2"; shift 2 ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d'; exit 0 ;;
    *) sage_die "unknown argument: $1" ;;
  esac
done

[ -z "$(sage_running "Sage RS")" ] || sage_die "Sage RS is running — quit it first"

DOMAIN="$SAGE_DEV_DOMAIN"
remove() {  # <path> — only paths that name the dev app
  local p="$1"
  case "$p" in
    *"/Sage RS"|*"/Sage RS/"*|*"/$DOMAIN"|*"/$DOMAIN.savedState") ;;
    *) sage_die "refusing to remove non-dev path: $p" ;;
  esac
  case "$p" in *"/Application Support/Sage"|*"/Application Support/Sage/"*|*"/$SAGE_PROD_DOMAIN") sage_die "refusing: $p is the installed Sage's" ;; esac
  if [ -e "$p" ]; then rm -rf -- "$p"; echo "removed $p"; fi
}

remove "$H/Library/Application Support/Sage RS"
if [ "$KEEP_MODELS" = 1 ]; then
  CACHES="$H/Library/Caches/Sage RS"
  if [ -d "$CACHES" ]; then
    find "$CACHES" -mindepth 1 -maxdepth 1 ! -name models -print0 | while IFS= read -r -d '' p; do remove "$p"; done
  fi
else
  remove "$H/Library/Caches/Sage RS"
fi
remove "$H/Library/Caches/$DOMAIN"
remove "$H/Library/HTTPStorages/$DOMAIN"
remove "$H/Library/WebKit/$DOMAIN"
remove "$H/Library/Saved Application State/$DOMAIN.savedState"
remove "$H/Library/Logs/Sage RS"

if [ "$H" = "$HOME" ] && defaults read "$DOMAIN" >/dev/null 2>&1; then
  defaults delete "$DOMAIN"
  echo "deleted defaults domain $DOMAIN"
fi

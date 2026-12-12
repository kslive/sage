# shellcheck shell=bash
# Shared configuration of Sage's scripts (build-app, dev-import, dev-reset, live-qa, mem-bench).
# Sourced (bash 3.2 compatible), never executed.
#
#   . "$(dirname "$0")/lib/sage.sh"
#   sage_flavor dev            # APP_NAME, BUNDLE_ID, APP_EXE, URL_SCHEME, CARGO_PKG, CARGO_BIN,
#                              # CARGO_FEATURES, PROTECTED_BUNDLE_IDS, APP_ENV_PREFIX, LAUNCH_LOCK
#
# Flavors: dev «Sage RS» (com.sage.app.rs, side by side with the installed Sage), prod «Sage»
# (com.sage.app == 1.1.0, release only), qa-probe «Sage QA Probe» (tools/sage-qa-probe: a trivial
# kit-ui app that self-tests the harness). The owner's installed app (com.sage.app) is protected:
# never built over, installed over, launched or written.

[ -n "${SAGE_LIB_SH:-}" ] && return 0
SAGE_LIB_SH=1

SAGE_RUST="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"   # rust/
SAGE_SCRIPTS="$SAGE_RUST/scripts"
KIT="$SAGE_RUST/kit"
export PATH="$HOME/.cargo/bin:$PATH"

# Lab (never the owner's data): snapshot of the owner's Sage data + QA/bench runs. Everything
# that holds note clones or app copies sits under a *.noindex directory (Spotlight, lessons rule 4).
SAGE_LAB="${SAGE_LAB:-$HOME/sage-rs-lab.noindex}"
QA_LAB="$SAGE_LAB/SageQA"
SAGE_SNAPSHOT_DEFAULT="$QA_LAB/snapshot.noindex"

# The owner's installed Sage 1.x (read-only sources of dev-import).
SAGE_PROD_DOMAIN="com.sage.app"
SAGE_DEV_DOMAIN="com.sage.app.rs"
SAGE_PROD_SUPPORT="$HOME/Library/Application Support/Sage"

APP_ENV_PREFIX="SAGE"
LAUNCH_LOCK="/tmp/sage-rs-launch.lock"

sage_die() {
  echo "error: $*" >&2
  exit 2
}

# sage_flavor <dev|prod|qa-probe> — app identity + cargo inputs of a flavor.
sage_flavor() {
  SAGE_FLAVOR="$1"
  case "$1" in
    dev)
      APP_NAME="Sage RS"; BUNDLE_ID="com.sage.app.rs"; URL_SCHEME="sage-rs"
      CARGO_PKG="sage-app"; CARGO_BIN="Sage"; CARGO_FEATURES=(--features dev)
      PROTECTED_BUNDLE_IDS="com.sage.app" ;;
    prod)
      APP_NAME="Sage"; BUNDLE_ID="com.sage.app"; URL_SCHEME="sage"
      CARGO_PKG="sage-app"; CARGO_BIN="Sage"; CARGO_FEATURES=(--features prod)
      PROTECTED_BUNDLE_IDS="" ;;   # building prod is allowed; installing/launching it is refused below
    qa-probe)
      APP_NAME="Sage QA Probe"; BUNDLE_ID="com.sage.app.rs.qa-probe"; URL_SCHEME=""
      CARGO_PKG="sage-qa-probe"; CARGO_BIN="sage-qa-probe"; CARGO_FEATURES=()
      PROTECTED_BUNDLE_IDS="com.sage.app com.sage.app.rs" ;;
    *) sage_die "flavor must be dev, prod or qa-probe (got '$1')" ;;
  esac
  APP_EXE="$APP_NAME"
  APP_SLUG="sage"
  APP_DIR_NAME="$APP_NAME"
}

# sage_running <app name> — pids of any running copy of the app (by executable path suffix).
sage_running() {
  pgrep -f "/$1.app/Contents/MacOS/$1\$" 2>/dev/null || true
}

# sage_drop_domain <scratch suite> — removes a QA/bench defaults suite (cfprefs + plist file).
# Refuses the owner's and the dev domain.
sage_drop_domain() {
  case "$1" in "$SAGE_PROD_DOMAIN"|"$SAGE_DEV_DOMAIN"|"") sage_die "refusing to drop domain '$1'" ;; esac
  defaults delete "$1" >/dev/null 2>&1 || true
  rm -f "$HOME/Library/Preferences/$1.plist"
}

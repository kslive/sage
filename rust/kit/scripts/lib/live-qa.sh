# shellcheck shell=bash
# kit scripts/lib/live-qa.sh — mechanics of a hidden live-QA run of a kit app's real bundle
# (ported from ember-rs rust/scripts/live-qa.sh; the scenarios stay in the app's own script).
# Sourced (bash 3.2 compatible), never executed; sources bundle.sh.
#
# Usage (the app's scripts/live-qa.sh):
#
#   APP_NAME="Sage RS"; BUNDLE_ID="com.sage.app.rs"     # required (see bundle.sh for APP_EXE,
#   APP_ENV_PREFIX="SAGE"                               #   APP_SLUG, LAUNCH_LOCK, PROTECTED_BUNDLE_IDS)
#   PROTECTED_BUNDLE_IDS="com.sage.app"                 # the owner's app: never launched, its domain guarded
#   # optional: APP_DIR_NAME (Library/{Logs,Application Support} dir, default $APP_NAME),
#   #   LOG_SUBSYSTEM (default $BUNDLE_ID), DEFAULTS_SUITE_ENV (default ${APP_ENV_PREFIX}_DEFAULTS_SUITE),
#   #   QA_SUITE (default $BUNDLE_ID.LiveQA-tests), GUARD_DOMAINS (default "$BUNDLE_ID $PROTECTED_BUNDLE_IDS"),
#   #   SCENARIO_TIMEOUT (s, default 420), KIT_QA_CACHE (watcher binary dir, default
#   #   ~/Library/Caches/kit-rs), KIT_QA_TRACE_RENDER=1 (kit-ui render trace → <launch>/stderr.log)
#   source "$KIT/scripts/lib/live-qa.sh"
#
#   kit_qa_init "$RUN" "$APP_SRC"           # RUN under *.noindex or $TMPDIR; copies + verifies the
#                                           # bundle, builds the screen guard, EXIT trap cleanup,
#                                           # takes the launch lock (/usr/bin/lockf -k $LAUNCH_LOCK)
#   KIT_QA_CLEANUP_PIDS+=("$MOCK_PID")      # helper processes (mock servers) killed on exit; an app
#                                           # that needs its own EXIT trap calls kit_qa_cleanup in it
#   kit_qa_suite_reset; defaults write "$QA_SUITE" app.key -bool true …   # the app's QA prefs
#   kit_qa_suite_save "$RUN/seed-prefs.plist"
#   for each scenario:
#     kit_qa_clone_home "$SEED" "$home"  |  kit_qa_fresh_home "$home"
#     kit_qa_suite_restore "$RUN/seed-prefs.plist"
#     KIT_QA_APP_ENV=("SAGE_BENCH_X=…")    # extra launch env of this launch (array, optional)
#     kit_qa_run_app "$RUN/S1" "$home" "scenario:S1;heartbeat;until:30:assert-root;…;quit"
#     [ "$KIT_QA_SCREEN_ABORT" = 1 ] && break
#   kit_qa_report "$RUN" [--owners owners.json]   # → $RUN/report.html; returns 1 on any failure
#
# Every launch: own temp home (CFFIXED_USER_HOME=HOME=<home>), the QA defaults suite through
# $DEFAULTS_SUITE_ENV (cfprefsd ignores the temp home, so the suite lives in the real
# ~/Library/Preferences — reset it per launch), `open -n -g -j` (hidden, never activated),
# <PREFIX>_NO_PROMPTS=1, the kit-qa step script (<PREFIX>_DEV_ACTIONS, results in
# <launch>/results.jsonl, snaps in <launch>/snaps). Guards: the screen guard
# (scripts/qa-window-watch.swift) kills the app the moment one of its windows is visible on a
# display (the run then stops: KIT_QA_SCREEN_ABORT=1); the defaults guard fails the launch when a
# $GUARD_DOMAINS domain changed (INFO instead when the owner's own copy of the app was running and
# wrote it). Offscreen parking for popovers is in-process (`offscreen:on|off`, kit-qa). Per launch:
# meta.json, os.log (`log show` of $LOG_SUBSYSTEM), panic.log, crash report, hang sample.

[ -n "${KIT_LIB_LIVE_QA_SH:-}" ] && return 0
KIT_LIB_LIVE_QA_SH=1

KIT_SCRIPTS="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
# shellcheck source=bundle.sh
. "$KIT_SCRIPTS/lib/bundle.sh"

KIT_QA_APP_ENV=()
KIT_QA_PID=""
KIT_QA_SCREEN_ABORT=0
KIT_QA_CLEANUP_PIDS=()

# Validates the QA config and fills its defaults (idempotent).
kit_qa_config() {
  kit_app_config
  kit_require_vars APP_ENV_PREFIX
  APP_DIR_NAME="${APP_DIR_NAME:-$APP_NAME}"
  LOG_SUBSYSTEM="${LOG_SUBSYSTEM:-$BUNDLE_ID}"
  DEFAULTS_SUITE_ENV="${DEFAULTS_SUITE_ENV:-${APP_ENV_PREFIX}_DEFAULTS_SUITE}"
  QA_SUITE="${QA_SUITE:-$BUNDLE_ID.LiveQA-tests}"
  GUARD_DOMAINS="${GUARD_DOMAINS:-$BUNDLE_ID $PROTECTED_BUNDLE_IDS}"
  SCENARIO_TIMEOUT="${SCENARIO_TIMEOUT:-420}"
  KIT_QA_CACHE="${KIT_QA_CACHE:-$HOME/Library/Caches/kit-rs}"
  local d
  for d in $PROTECTED_BUNDLE_IDS; do
    case "$QA_SUITE" in "$d") kit_die "QA_SUITE must not be the protected domain $d" ;; esac
  done
}

# kit_qa_now — unix time with sub-second precision.
kit_qa_now() {
  python3 -c 'import time; print(time.time())'
}

# kit_qa_build_watch — compiles scripts/qa-window-watch.swift (when newer) → $KIT_QA_WATCH.
kit_qa_build_watch() {
  kit_qa_config
  local src="$KIT_SCRIPTS/qa-window-watch.swift"
  KIT_QA_WATCH="$KIT_QA_CACHE/qa-window-watch"
  mkdir -p "$KIT_QA_CACHE"
  if [ ! -x "$KIT_QA_WATCH" ] || [ "$src" -nt "$KIT_QA_WATCH" ]; then
    swiftc -O -o "$KIT_QA_WATCH" "$src"
  fi
}

# EXIT trap: kills the app under test and helper processes, unregisters + deletes the copies.
kit_qa_cleanup() {
  [ -n "$KIT_QA_PID" ] && kill "$KIT_QA_PID" 2>/dev/null || true
  local p
  for p in ${KIT_QA_CLEANUP_PIDS[@]+"${KIT_QA_CLEANUP_PIDS[@]}"}; do kill "$p" 2>/dev/null || true; done
  kit_cleanup_app_copies
}

# kit_qa_init <run dir> <app src> — run dir (physical path → $RUN), bundle copy ($APP, $BIN,
# $BUILD_INFO), screen guard, cleanup trap, launch lock.
kit_qa_init() {
  kit_qa_config
  mkdir -p "$1"
  RUN="$(kit_physical_dir "$1")"   # physical: pgrep matches the process path
  kit_require_unindexed "$RUN"
  trap kit_qa_cleanup EXIT
  kit_app_copy "$2" "$RUN"
  APP="$KIT_APP_COPY"
  BIN="$APP/Contents/MacOS/$APP_EXE"
  [ -x "$BIN" ] || kit_die "no app binary at $BIN"
  KIT_QA_APP_SRC="$2"
  codesign --verify --deep --strict "$APP"
  local id
  id="$(kit_bundle_id_of "$APP")"
  [ "$id" = "$BUNDLE_ID" ] || kit_die "$APP is $id, expected $BUNDLE_ID"
  kit_refuse_protected "$id"
  BUILD_INFO="$(stat -f '%Sm' -t '%Y-%m-%d %H:%M:%S' "$BIN") $(shasum -a 256 "$BIN" | cut -c1-12)"
  echo "   app: $APP ($BUILD_INFO)"
  kit_qa_build_watch
  kit_hold_launch_lock "$RUN"
}

# The QA suite starts empty (both the domain name and its path form land in the real
# ~/Library/Preferences: cfprefsd ignores the temp home).
kit_qa_suite_reset() {
  kit_qa_config
  defaults delete "$QA_SUITE" >/dev/null 2>&1 || true
}

# kit_qa_suite_save <plist> / kit_qa_suite_restore <plist> — snapshot of the QA suite, restored
# before every launch so no launch inherits another's state.
kit_qa_suite_save() {
  kit_qa_config
  defaults export "$QA_SUITE" "$1"
}
kit_qa_suite_restore() {
  kit_qa_suite_reset
  defaults import "$QA_SUITE" "$1"
}

# kit_qa_clone_home <seed home> <home> — APFS clone (`cp -c`) of a prepared seed home.
kit_qa_clone_home() {
  rm -rf "$2"
  cp -c -R "$1" "$2"
}

# kit_qa_fresh_home <home> — an empty home with the Library layout an app expects.
kit_qa_fresh_home() {
  kit_qa_config
  rm -rf "$1"
  mkdir -p "$1/Library/Application Support/$APP_DIR_NAME" "$1/Library/Caches/$APP_DIR_NAME" \
    "$1/Library/Preferences" "$1/Library/Logs/$APP_DIR_NAME"
}

# Pids of other copies of the app (same executable name, not the run's copy): the owner's own
# dev app writes the guarded domain itself.
kit_qa_user_app_pids() {
  # Match the executable, not the command line. A preview launched with
  # arguments (e.g. --whats-new) still owns its preferences. An argument
  # pointing to a bundle must not turn a build script into that preview.
  ps -axww -o pid=,comm= | awk -v suffix="/Contents/MacOS/$APP_EXE" -v run="$BIN" '
    { pid = $1; sub(/^[[:space:]]*[0-9]+[[:space:]]+/, "") }
    $0 != run && length($0) >= length(suffix) && substr($0, length($0) - length(suffix) + 1) == suffix { print pid }
  '
}

# kit_qa_export_domains <dir> <before|after> — `defaults export` of every guarded domain.
kit_qa_export_domains() {
  local d
  for d in $GUARD_DOMAINS; do
    defaults export "$d" - > "$1/defaults.$d.$2.plist" 2>/dev/null || : > "$1/defaults.$d.$2.plist"
  done
}

# kit_qa_defaults_guard <dir> <user app pids before> — compares the guarded domains; a change
# appends a `guard:user-defaults-unchanged` row to results.jsonl (failed, or INFO when another
# copy of the app was running). Prints the number of failures it added (0/1).
kit_qa_defaults_guard() {
  local dir="$1" user_app="$2" d changed=""
  kit_qa_export_domains "$dir" after
  : > "$dir/user-defaults.diff"
  for d in $GUARD_DOMAINS; do
    if ! cmp -s "$dir/defaults.$d.before.plist" "$dir/defaults.$d.after.plist"; then
      changed="$changed $d"
      { echo "== $d"; diff "$dir/defaults.$d.before.plist" "$dir/defaults.$d.after.plist" || true; } >> "$dir/user-defaults.diff"
    fi
  done
  if [ -z "$changed" ]; then
    rm -f "$dir/user-defaults.diff"
    echo 0
    return 0
  fi
  # Another dev copy can account only for changes to its own domain.
  # A change in any protected domain is always a failure.
  if [ "$changed" = " $BUNDLE_ID" ]; then
    user_app="$(printf '%s\n%s' "$user_app" "$(kit_qa_user_app_pids)" | sort -u | tr '\n' ' ' | xargs)"
  else
    user_app=""
  fi
  python3 - "$dir/results.jsonl" "$dir/user-defaults.diff" "$changed" "$user_app" "$APP_NAME" <<'PY'
import json, os, sys, time
path, diff, domains, user_app, app = sys.argv[1:]
changed = [l[2:].strip().removeprefix("<key>").removesuffix("</key>") for l in open(diff) if l[:2] in ("< ", "> ") and "<key>" in l]
steps = [json.loads(l) for l in open(path) if l.strip()] if os.path.exists(path) else []
what = f"defaults domain(s){domains} changed during the launch: {', '.join(sorted(set(changed))) or 'values'} (user-defaults.diff)"
info = bool(user_app)  # the owner's own copy of the app writes its domain itself: report, do not fail
row = {"detail": (f"INFO (another {app} was running, pid {user_app}): " if info else "") + what,
       "gap_ms": None, "i": len(steps), "ms": 0.0, "ok": info,
       "scenario": steps[0]["scenario"] if steps else "", "step": "guard:user-defaults-unchanged", "t": time.time()}
open(path, "a").write(json.dumps(row, ensure_ascii=False) + "\n")
PY
  if [ -n "$user_app" ]; then echo 0; else echo 1; fi
}

# kit_qa_launch <dir> <home> <actions> — hidden launch with the standard QA environment plus
# KIT_QA_APP_ENV; sets KIT_QA_PID (empty when the app did not start) and starts the screen guard.
kit_qa_launch() {
  kit_qa_config
  local dir="$1" home="$2" actions="$3" p="$APP_ENV_PREFIX"
  local env=(--env "CFFIXED_USER_HOME=$home" --env "HOME=$home" --env "$DEFAULTS_SUITE_ENV=$QA_SUITE"
             --env "${p}_NO_PROMPTS=1" --env "${p}_QA_RESULTS=$dir/results.jsonl"
             --env "${p}_DEV_SNAP_DIR=$dir/snaps" --env "${p}_BENCH_MARKS=$dir/marks.txt"
             --env "${p}_DEV_ACTIONS=$actions")
  local kv
  for kv in ${KIT_QA_APP_ENV[@]+"${KIT_QA_APP_ENV[@]}"}; do env+=(--env "$kv"); done
  [ "${KIT_QA_TRACE_RENDER:-0}" = 1 ] && env+=(--stderr "$dir/stderr.log" --env KIT_UI_TRACE_RENDER=1)
  mkdir -p "$dir/snaps"
  open -n -g -j "${env[@]}" -a "$APP"
  KIT_QA_PID=""
  for _ in $(seq 100); do
    KIT_QA_PID="$(pgrep -nf "^$BIN\$" || true)"
    [ -n "$KIT_QA_PID" ] && break
    sleep 0.2
  done
  [ -n "$KIT_QA_PID" ] || return 1
  "$KIT_QA_WATCH" "$KIT_QA_PID" "$dir/results.jsonl" "$(basename "$dir")" &
}

# kit_qa_stop — ends the app under test (hang sample first when it is still running).
kit_qa_stop() {  # $1 = dir
  if [ -n "$KIT_QA_PID" ] && kill -0 "$KIT_QA_PID" 2>/dev/null; then
    sample "$KIT_QA_PID" 3 -file "$1/hang-sample.txt" >/dev/null 2>&1 || true
    kill "$KIT_QA_PID" 2>/dev/null || true
    sleep 1
    kill -9 "$KIT_QA_PID" 2>/dev/null || true
  fi
  KIT_QA_PID=""
}

# kit_qa_collect <dir> <home> <start time> — os.log, panic.log, crash report → prints the crash
# report path (empty when none).
kit_qa_collect() {
  local dir="$1" home="$2" start="$3" crash=""
  sleep 1
  log show --start "$start" --style compact --info --debug \
    --predicate "subsystem == \"$LOG_SUBSYSTEM\" OR (process == \"$APP_EXE\" AND messageType >= 16)" \
    > "$dir/os.log" 2>/dev/null || true
  local plog="$home/Library/Logs/$APP_DIR_NAME/panic.log"
  [ -s "$plog" ] && cp "$plog" "$dir/panic.log"
  crash="$(find "$HOME/Library/Logs/DiagnosticReports" -name "$APP_EXE*" -newermt "$start" 2>/dev/null | head -1 || true)"
  if [ -n "$crash" ]; then
    cp "$crash" "$dir/"
    crash="$dir/$(basename "$crash")"
  fi
  printf '%s\n' "$crash"
}

# kit_qa_run_app <dir> <home> <actions> [timeout] — one guarded launch running the step script to
# its end; writes <dir>/{results.jsonl,snaps/,os.log,panic.log,meta.json}. Sets KIT_QA_STATUS
# (exited | did-not-start | timeout | did-not-quit | crashed | screen-guard-abort) and
# KIT_QA_SCREEN_ABORT=1 when the screen guard fired.
kit_qa_run_app() {
  kit_qa_config
  local dir="$1" home="$2" actions="$3" timeout="${4:-$SCENARIO_TIMEOUT}"
  mkdir -p "$dir"
  rm -f "$dir/results.jsonl"
  local start t0 exit_at="" user_app status="started"
  start="$(date '+%Y-%m-%d %H:%M:%S')"
  t0="$(kit_qa_now)"
  kit_qa_export_domains "$dir" before
  user_app="$(kit_qa_user_app_pids)"
  if ! kit_qa_launch "$dir" "$home" "$actions"; then
    status="did-not-start"
  else
    local deadline=$(( $(date +%s) + timeout ))
    while kill -0 "$KIT_QA_PID" 2>/dev/null; do
      if grep -q '"done": *true' "$dir/results.jsonl" 2>/dev/null; then
        # The script ended (normally with `quit`): the app must exit by itself.
        local quit_deadline=$(( $(date +%s) + 60 ))
        while kill -0 "$KIT_QA_PID" 2>/dev/null && [ "$(date +%s)" -lt "$quit_deadline" ]; do sleep 0.2; done
        break
      fi
      if [ "$(date +%s)" -ge "$deadline" ]; then status="timeout"; break; fi
      sleep 0.5
    done
    exit_at="$(kit_qa_now)"
    if kill -0 "$KIT_QA_PID" 2>/dev/null; then
      [ "$status" = started ] && status="did-not-quit"
      kit_qa_stop "$dir"
    elif grep -q '"done": *true' "$dir/results.jsonl" 2>/dev/null; then
      status="exited"
    elif grep -q '"step": *"screen-guard"' "$dir/results.jsonl" 2>/dev/null; then
      status="screen-guard-abort"
      KIT_QA_SCREEN_ABORT=1
    else
      status="crashed"
    fi
  fi
  KIT_QA_PID=""
  local crash
  crash="$(kit_qa_collect "$dir" "$home" "$start")"
  python3 - "$dir/meta.json" "$status" "$t0" "${exit_at:-0}" "$crash" "$actions" <<'PY'
import json, sys
path, status, t0, t1, crash, actions = sys.argv[1:]
json.dump({"status": status, "launched": float(t0), "exited": float(t1), "crash_report": crash or None,
           "actions": actions.split(";")}, open(path, "w"), ensure_ascii=False, indent=1)
PY
  local nfail
  nfail="$(grep -c '"ok": *false' "$dir/results.jsonl" 2>/dev/null || true)"
  nfail=$(( ${nfail:-0} + $(kit_qa_defaults_guard "$dir" "$user_app") ))
  KIT_QA_STATUS="$status"
  echo "   $(basename "$dir"): $status, $nfail failed step(s)"
}

# Joins step lines (one `echo ";…"` per line in scenario functions) into one script.
kit_qa_join() {
  tr -d '\n'
}

# kit_qa_report <run dir> [live-qa-report.py args…] — writes <run>/report.html; returns 1 when
# any step failed or a launch crashed/panicked/hung.
kit_qa_report() {
  kit_qa_config
  local run="$1"; shift
  python3 "$KIT_SCRIPTS/live-qa-report.py" "$run" --title "$APP_NAME" --subsystem "$LOG_SUBSYSTEM" \
    --app "${KIT_QA_APP_SRC:-}" --build "${BUILD_INFO:-}" "$@"
}

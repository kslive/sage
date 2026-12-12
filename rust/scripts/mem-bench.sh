#!/usr/bin/env bash
# Memory/CPU bench of the real «Sage RS» bundle vs the installed Sage 1.1.0 (specs/05 §5.12:
# idle without editor ≤ 35 MB, with editor app ≤ 60 MB + WebKit ≤ 60 MB).
#
#   scripts/mem-bench.sh [--no-build] [--app <bundle>] [--out <dir>] [--scenarios idle,notes,chat20,model]
#                        [--seed <snapshot>] [--no-swift] [--diag] [--env K=V]…
#   scripts/mem-bench.sh --self-test        # mechanics on «Sage QA Probe» (no Sage needed)
#
# --diag: allocation breakdown instead of a clean measurement — the bench copy is re-signed with
# get-task-allow (same dev identity) and launched with MallocStackLogging=lite; the final sample of
# each scenario adds <label>.heap-full.txt (`heap -s`) and <label>.malloc-tree.txt (`malloc_history
# -callTree -invert`, live allocations by call site). Stack logging inflates the footprint: never
# report --diag numbers. --env K=V (repeatable): extra launch environment (experiments, e.g.
# MallocSpaceEfficient=1). The model scenario uses the GPU: run it under
# `/usr/bin/lockf -k /tmp/sage-rs-gpu.lock` when other agents evaluate local models.
#
# Each scenario: fresh hidden launch (kit/scripts/lib/mem-bench.sh = the live-QA launch: temp home
# seeded from the dev-import snapshot with a placeholder cloud key, bench suite
# com.sage.app.rs.MemoryBench, lockf, screen + defaults guards, SAGE_CLOUD_BASE = kit-cloud mock),
# a 4 Hz phys_footprint/CPU sampler of the app and its WebKit helpers, `mark:` phases:
#   idle    launch → vault, sampled 30 s later (no note open; the editor web view is pre-warmed)
#   notes   opens 5 notes one after another (editor = WKWebView), sampled on the 5th and 30 s later
#   chat20  20 chat turns on mock DeepSeek, sampled after the 20th turn and 30 s later
#   model   local model resident (wait:model-loaded), sampled; then DeepSeek selected, sampled again
#           (shows whether the ModelHost releases the weights on the switch)
# The final sample of a scenario adds vmmap/heap/leaks. Unless --no-swift, the running
# /Applications/Sage.app (1.1.0) is read passively (phys_footprint only; never launched, driven or
# suspended) for the comparison row. Results: <out>/results.tsv, <out>/<scenario>/{timeline.tsv,
# phase-peaks.tsv,marks.txt,<label>.*}, <out>/report.txt (with the load average before/after).
set -euo pipefail

. "$(dirname "$0")/lib/sage.sh"
cd "$SAGE_RUST"

BUILD=1; APP_SRC=""; OUT=""; SCENARIOS="idle,notes,chat20,model"; SEED="$SAGE_SNAPSHOT_DEFAULT"; SWIFT=1; SELF_TEST=0; DIAG=0; EXTRA_ENV=()
while [ $# -gt 0 ]; do
  case "$1" in
    --no-build) BUILD=0; shift ;;
    --app) APP_SRC="$2"; BUILD=0; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --scenarios) SCENARIOS="$2"; shift 2 ;;
    --seed) SEED="$2"; shift 2 ;;
    --no-swift) SWIFT=0; shift ;;
    --self-test) SELF_TEST=1; shift ;;
    --diag) DIAG=1; shift ;;
    --env) EXTRA_ENV+=("$2"); shift 2 ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d'; exit 0 ;;
    *) sage_die "unknown argument: $1" ;;
  esac
done

if [ "$SELF_TEST" = 1 ]; then sage_flavor qa-probe; SCENARIOS="idle"; else sage_flavor dev; fi
QA_SUITE="com.sage.app.rs.MemoryBench"
. "$KIT/scripts/lib/mem-bench.sh"

OUT_DIR="${OUT:-$QA_LAB/MemBench.noindex/$(date +%Y%m%d-%H%M%S)$([ "$SELF_TEST" = 1 ] && echo -selftest)}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SAGE_RUST/target/LiveQA}"
[ -f "$SEED/snapshot.json" ] || sage_die "no dev-import snapshot at $SEED (run scripts/dev-import.sh --snapshot-only)"

cargo_quiet() {
  cargo "$@" 2>&1 | grep -v "unused workspace\|consider removing\|^ *|\|^ *-->\|^\s*= note\|^$\|^[0-9]* |\|manifest) generated\|^\s*Compiling\|^\s*Finished" >&2 || true
}
cargo_quiet build --release -p sage-dev-import
TOOL="$CARGO_TARGET_DIR/release/sage-dev-import"
if [ -z "$APP_SRC" ]; then
  APP_SRC="${SAGE_DIST_DIR:-$SAGE_RUST/dist.noindex}/$APP_NAME.app"
  [ "$BUILD" = 1 ] && scripts/build-app.sh --flavor "$SAGE_FLAVOR" 2>&1 | tail -3
fi
[ -d "$APP_SRC" ] || sage_die "no app bundle at $APP_SRC"

kit_bench_init "$OUT_DIR" "$APP_SRC"    # → $OUT, $APP, $PROBE, $RESULTS; lock held; cleanup trap
echo "== mem bench → $OUT"
LOAD_BEFORE="$(sysctl -n vm.loadavg)"
if [ "$DIAG" = 1 ]; then
  . "$SAGE_SCRIPTS/lib/signing.sh"
  sage_dev_sign_ensure
  printf '<?xml version="1.0" encoding="UTF-8"?>\n<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n<plist version="1.0"><dict><key>com.apple.security.get-task-allow</key><true/></dict></plist>\n' > "$OUT/diag.entitlements"
  codesign --force --keychain "$SAGE_SIGN_KEYCHAIN" --sign "$SAGE_SIGN_HASH" --entitlements "$OUT/diag.entitlements" "$APP"
  codesign --verify --deep --strict "$APP"
  echo "   --diag: get-task-allow + MallocStackLogging=lite (footprints inflated — breakdown only)"
fi

MOCK_URL=""
if [ "$SELF_TEST" = 0 ]; then
  cargo_quiet build --release --manifest-path "$KIT/Cargo.toml" -p kit-cloud --features mock --example mock_server
  "$CARGO_TARGET_DIR/release/examples/mock_server" > "$OUT/mock.out" 2> "$OUT/mock.err" &
  KIT_QA_CLEANUP_PIDS+=("$!")
  for _ in $(seq 100); do MOCK_URL="$(sed -n 's/^SAGE_CLOUD_BASE=//p' "$OUT/mock.out" 2>/dev/null)"; [ -n "$MOCK_URL" ] && break; sleep 0.1; done
  [ -n "$MOCK_URL" ] || sage_die "mock cloud server did not start"
fi

kit_qa_suite_reset
defaults import "$QA_SUITE" "$SEED/defaults.plist"
defaults write "$QA_SUITE" sage.onboarded -bool true
defaults write "$QA_SUITE" sage.whatsnew.version -string 2.0.0
defaults write "$QA_SUITE" sage.update.auto -bool false
defaults write "$QA_SUITE" sage.gen.launch -bool false
defaults write "$QA_SUITE" sage.git.autosync -bool false
kit_qa_suite_save "$OUT/seed-prefs.plist"

prepare() {  # <scenario> → $HOME_DIR seeded, suite restored
  HOME_DIR="$OUT/$1/home"
  mkdir -p "$OUT/$1"
  kit_qa_fresh_home "$HOME_DIR"
  "$TOOL" install --from "$SEED" --home "$HOME_DIR" --fake-secrets > "$OUT/$1/install.log"
  kit_qa_suite_restore "$OUT/seed-prefs.plist"
  defaults write "$QA_SUITE" sage.vault.path -string "$(sed -n 's/^vault=//p' "$OUT/$1/install.log")"
  KIT_QA_APP_ENV=("SAGE_QA=1")
  [ -n "$MOCK_URL" ] && KIT_QA_APP_ENV+=("SAGE_CLOUD_BASE=$MOCK_URL")
  [ "$DIAG" = 1 ] && KIT_QA_APP_ENV+=("MallocStackLogging=lite")
  KIT_QA_APP_ENV+=(${EXTRA_ENV[@]+"${EXTRA_ENV[@]}"})
  return 0
}

# bench <scenario> <actions> <label:final>… — launch, then snapshot each label in order.
bench() {
  local scn="$1" actions="$2" spec label final
  shift 2
  prepare "$scn"
  kit_bench_launch "$scn" "$HOME_DIR" "$actions" || return 0
  for spec in "$@"; do
    label="${spec%%:*}"; final="${spec#*:}"
    kit_bench_wait_mark "$scn" "$label" 1800 && kit_bench_snapshot "$scn" "$label" "$final" || break
    if [ "$DIAG" = 1 ] && [ "$final" = 1 ]; then
      heap -s "$KIT_QA_PID" > "$OUT/$scn/$label.heap-full.txt" 2>&1 || true
      malloc_history "$KIT_QA_PID" -callTree -invert > "$OUT/$scn/$label.malloc-tree.txt" 2>&1 || true
    fi
  done
  kit_bench_finish "$scn"
}

BOOT="heartbeat;until:30:assert-root;until:20:wait:idle"
IFS=',' read -r -a LIST <<< "$SCENARIOS"
for scn in "${LIST[@]}"; do
  if [ "$SELF_TEST" = 1 ]; then
    bench idle "heartbeat;until:10:assert-text:Sage QA probe;mark:launched;wait:5;mark:idle5;wait:900" launched:0 idle5:1
    continue
  fi
  case "$scn" in
    idle) bench idle "$BOOT;mark:launched;wait:30;mark:idle30;wait:900" launched:0 idle30:1 ;;
    notes)
      steps="$BOOT;mark:launched"
      for i in 0 1 2 3 4; do steps="$steps;open:@note$i;until:20:assert-editor-ready;wait:2"; done
      bench notes "$steps;mark:note5;wait:30;mark:after30;wait:900" note5:0 after30:1 ;;
    chat20)
      steps="$BOOT;engine:deepseek;open-chat:@root;chat-new;until:5:assert-route:chat;mark:launched"
      for i in $(seq 1 20); do steps="$steps;chat-send:Вопрос номер $i — что лежит в корне хранилища?;until:120:wait:chat-idle"; done
      bench chat20 "$steps;mark:turn20;wait:30;mark:after30;wait:900" launched:0 turn20:0 after30:1 ;;
    model)
      # `switched`: DeepSeek selected after the local model was resident — whether the ModelHost
      # releases it then (or only on idle/memory pressure) is what this sample shows.
      bench model "$BOOT;engine:local;until:900:wait:model-loaded;mark:loaded;wait:5;engine:deepseek;until:60:wait:idle;wait:10;mark:switched;wait:900" \
        loaded:0 switched:1 ;;
    *) sage_die "unknown scenario $scn" ;;
  esac
  [ "$KIT_QA_SCREEN_ABORT" = 1 ] && { echo "!! screen guard fired — bench aborted" >&2; break; }
done

if [ "$SWIFT" = 1 ]; then
  kit_bench_passive "$(pgrep -nf '^/Applications/Sage.app/Contents/MacOS/Sage$' || true)" sage-1.1.0-installed
fi
column -t -s "$(printf '\t')" "$RESULTS" | tee "$OUT/report.txt"
for f in "$OUT"/*/phase-peaks.tsv; do
  [ -f "$f" ] && { echo "-- $(basename "$(dirname "$f")")"; column -t -s "$(printf '\t')" "$f"; } | tee -a "$OUT/report.txt"
done
echo "load average: before $LOAD_BEFORE, after $(sysctl -n vm.loadavg)$([ "$DIAG" = 1 ] && echo ' (--diag run: footprints inflated)')$([ ${#EXTRA_ENV[@]} -gt 0 ] && echo "; env: ${EXTRA_ENV[*]}")" | tee -a "$OUT/report.txt"
sage_drop_domain "$QA_SUITE"
echo "→ $OUT/report.txt"

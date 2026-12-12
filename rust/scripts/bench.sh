#!/usr/bin/env bash
# Runs Sage's perf benches against the budgets of specs/05 §5.12 and specs/06 §12 and collects one
# report (every bench prints the sage_bench::Report TSV: metric, value, unit, budget, status).
#
#   scripts/bench.sh [--only search_bench,chat_bench,…] [--seed <snapshot>]
#
# Headless: tools/sage-bench `search_bench` on a synthetic 5k-note / 50 MB vault (the budget's
# size) and on an APFS copy of the dev-import snapshot's vault clone (the owner's real structure;
# names and numbers only in the report). UI benches (offscreen, parked windows): the sage-app
# release rendering suites (shell, settings and first run), chat, editor and palette.
# Output: $SAGE_LAB/SageQA/Bench.noindex/<time>/{<bench>.tsv,report.tsv}; exit 1 when any metric
# is over budget or a bench failed to run.
set -euo pipefail

. "$(dirname "$0")/lib/sage.sh"
cd "$SAGE_RUST"

ONLY=""; SEED="$SAGE_SNAPSHOT_DEFAULT"
while [ $# -gt 0 ]; do
  case "$1" in
    --only) ONLY=",$2,"; shift 2 ;;
    --seed) SEED="$2"; shift 2 ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d'; exit 0 ;;
    *) sage_die "unknown argument: $1" ;;
  esac
done
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SAGE_RUST/target/LiveQA}"
OUT="$QA_LAB/Bench.noindex/$(date +%Y%m%d-%H%M%S)"
mkdir -p "$OUT"
FAILED=0

want() { [ -z "$ONLY" ] || case "$ONLY" in *",$1,"*) return 0 ;; *) return 1 ;; esac; }

run() {  # <label> <run|test> <cargo args…> — appends the bench's rows to report.tsv
  local label="$1" sub="$2"; shift 2
  echo "== $label"
  if cargo "$sub" --quiet --release "$@" > "$OUT/$label.tsv" 2> "$OUT/$label.err"; then :; else
    grep -q "OVER" "$OUT/$label.tsv" 2>/dev/null || { echo "   $label failed to run ($OUT/$label.err)"; FAILED=1; }
  fi
  # Metric rows only (5 tab-separated fields ending in a status), whatever else the harness printed.
  awk -v b="$label" -F'\t' 'NF == 5 && $5 ~ /^(ok|OVER|info)$/ {print b "\t" $0}' "$OUT/$label.tsv" >> "$OUT/report.tsv"
  grep -E "	OVER$" "$OUT/$label.tsv" && FAILED=1 || true
}

printf 'bench\tmetric\tvalue\tunit\tbudget\tstatus\n' > "$OUT/report.tsv"
if want search_bench; then
  run search_bench-synthetic5k run -p sage-bench --example search_bench -- --synthetic 5000
  VAULT="$(find "$SEED/Vault" -mindepth 1 -maxdepth 1 -type d 2>/dev/null | head -1)"
  if [ -n "$VAULT" ]; then
    TMP="$(mktemp -d)"
    cp -c -R "$VAULT" "$TMP/vault"
    run search_bench-owner-structure run -p sage-bench --example search_bench -- --vault "$TMP/vault"
    rm -rf "$TMP"
  fi
fi
for ex in render_bench chat_bench editor_bench palette_bench; do
  want "$ex" || continue
  if [ "$ex" = render_bench ]; then
    # The real interaction tests already drive these transitions and enforce their budgets.
    # Include their measurements in the same report instead of maintaining a second fixture.
    run "$ex" test --no-fail-fast -p sage-app --test shell --test settings_interaction --test first_run
    for metric in route_switch_main_ms_max tree_10000_expand_main_ms_max settings_tab_cold_ms_max onboarding_transition_main_ms_max; do
      if ! grep -q "^$metric[[:space:]]" "$OUT/$ex.tsv"; then
        echo "   $ex did not report $metric"; FAILED=1
      fi
    done
  elif [ "$ex" = editor_bench ] && [ -f crates/sage-app/tests/editor_switch_bench.rs ]; then
    run "$ex" test -p sage-app --test editor_switch_bench   # SageEditor's [[test]] (harness = false)
  elif [ -f "crates/sage-app/examples/$ex.rs" ]; then
    run "$ex" run -p sage-app --example "$ex"
  else
    echo "== $ex: missing benchmark"; FAILED=1
  fi
done

column -t -s "$(printf '\t')" "$OUT/report.tsv"
echo "→ $OUT/report.tsv"
exit $FAILED

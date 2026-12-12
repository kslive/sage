#!/usr/bin/env bash
# Hidden live QA of the real «Sage RS» bundle (WORK.md W20, ARCHITECTURE.md §11.7, lessons rules 1–5).
#
#   scripts/live-qa.sh [--no-build] [--app <bundle>] [--scenarios S1,S2,…] [--out <dir>] [--seed <snapshot>]
#   scripts/live-qa.sh --self-test        # harness self-test on «Sage QA Probe» (no Sage needed)
#
# Mechanics (kit/scripts/lib/live-qa.sh + bundle.sh), per launch:
#   * the bundle is copied into the run dir under $SAGE_LAB/SageQA/LiveQA.noindex/runs/<time>/ (never
#     indexed), `lsregister -u` + deleted on exit; codesign + bundle id verified; protected ids refused;
#   * one live copy machine-wide: /usr/bin/lockf -k /tmp/sage-rs-launch.lock;
#   * own temp home (CFFIXED_USER_HOME=HOME=<launch>/home) seeded from the dev-import snapshot
#     ($SAGE_LAB/SageQA/snapshot.noindex, scripts/dev-import.sh): `sage-dev-import install
#     --fake-secrets` clones the owner's vault/models/chats into the home's «Sage RS» dirs, with a
#     placeholder cloud key — never the real key, never the owner's live data;
#   * defaults: the QA suite com.sage.app.rs.LiveQA-tests (SAGE_DEFAULTS_SUITE), restored from the
#     seed before every launch; the guarded domains com.sage.app.rs and com.sage.app must be
#     byte-identical after the launch (defaults-unchanged guard);
#   * `open -n -g -j` (hidden, never activated), SAGE_NO_PROMPTS=1, SAGE_QA=1 (no status item),
#     SAGE_CLOUD_BASE = the kit-cloud mock server (no real cloud call, ever);
#   * screen guard (qa-window-watch: any window of the copy visible on a display → app killed, run
#     aborted), in-process offscreen park for popovers (`offscreen:on|off`), main-thread stall
#     detector (`heartbeat`: gaps > 250 ms recorded with a `sample`, `heartbeat:check` fails);
#   * results.jsonl, snaps, os.log, panic/crash/hang reports → report.html (+ latest-report.html).
#
# Scenarios (Sage app verbs: crates/sage-app/src/qa.rs — route, assert-route, open, select-folder,
# open-chat, chat-new, tree:{new-note,new-folder,rename,move,delete}, confirm-delete/cancel-delete,
# assert-file, external-write, deeplink, engine, assert-engine, wait:idle; editor: assert-editor-ready,
# editor-insert, assert-editor-text; chat: chat-send, wait:chat-idle, assert-chat:<idle|running|error>,
# assert-last-tool; wait:model-loaded; generic verbs: kit_qa::verbs):
#   S1 launch → vault · S2 tree ops (new/rename/move/delete + confirm) · S3 editor type/switch/save +
#   external change · S4 search palette · S5 chat on mock DeepSeek (folder listing via tools) ·
#   S6 chat on the resident local model · S7 settings · S8 onboarding (fresh home = after dev-reset)
#   · S9 What's New 2.0 (1.1.0 user) · S10 quit flush + relaunch · S11 deep link sage-rs:// ·
#   S12 live resize · E mandatory + conversational sage-eval scenarios through the UI on mock cloud
#   (EL: on the local model, opt-in) · X<name>/F<name>: ad-hoc ($QA_ACTIONS; F = fresh home).
# Default set: S1–S5,S7–S12,E. Exit 1 when any step failed or a launch crashed/hung/did not quit.
set -euo pipefail

. "$(dirname "$0")/lib/sage.sh"
cd "$SAGE_RUST"

BUILD=1; APP_SRC=""; SCENARIOS="S1,S2,S3,S4,S5,S7,S8,S9,S10,S11,S12,E"; OUT=""; SEED="$SAGE_SNAPSHOT_DEFAULT"; SELF_TEST=0
while [ $# -gt 0 ]; do
  case "$1" in
    --no-build) BUILD=0; shift ;;
    --app) APP_SRC="$2"; BUILD=0; shift 2 ;;
    --scenarios) SCENARIOS="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --seed) SEED="$2"; shift 2 ;;
    --self-test) SELF_TEST=1; shift ;;
    -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d'; exit 0 ;;
    *) sage_die "unknown argument: $1" ;;
  esac
done

if [ "$SELF_TEST" = 1 ]; then sage_flavor qa-probe; else sage_flavor dev; fi
QA_SUITE="com.sage.app.rs.LiveQA-tests"
SCENARIO_TIMEOUT="${SCENARIO_TIMEOUT:-420}"
. "$KIT/scripts/lib/live-qa.sh"

QA_ROOT="$QA_LAB/LiveQA.noindex"
RUN_DIR="${OUT:-$QA_ROOT/runs/$(date +%Y%m%d-%H%M%S)$([ "$SELF_TEST" = 1 ] && echo -selftest)}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$SAGE_RUST/target/LiveQA}"
[ -f "$SEED/snapshot.json" ] || sage_die "no dev-import snapshot at $SEED (run scripts/dev-import.sh --snapshot-only)"

# ------------------------------------------------------------------------------------- inputs
cargo_quiet() {
  cargo "$@" 2>&1 | grep -v "unused workspace\|consider removing\|^ *|\|^ *-->\|^\s*= note\|^$\|^[0-9]* |\|manifest) generated\|^\s*Compiling\|^\s*Finished" >&2 || true
}
echo "== tools"
cargo_quiet build --release -p sage-dev-import
TOOL="$CARGO_TARGET_DIR/release/sage-dev-import"
[ -x "$TOOL" ] || sage_die "sage-dev-import did not build"
if [ -z "$APP_SRC" ]; then
  APP_SRC="${SAGE_DIST_DIR:-$SAGE_RUST/dist.noindex}/$APP_NAME.app"
  if [ "$BUILD" = 1 ]; then
    echo "== building $APP_NAME"
    scripts/build-app.sh --flavor "$SAGE_FLAVOR" 2>&1 | tail -3
  fi
fi
[ -d "$APP_SRC" ] || sage_die "no app bundle at $APP_SRC"

echo "== live QA run → $RUN_DIR"
kit_qa_init "$RUN_DIR" "$APP_SRC"      # → $RUN, $APP, $BIN, $BUILD_INFO; lock held; cleanup trap

MOCK_URL=""; MOCK_PID=""
# start_mock [rules.json] — (re)starts the kit-cloud mock (scripted replies, else built-in rules).
start_mock() {
  [ -n "$MOCK_PID" ] && kill "$MOCK_PID" 2>/dev/null && wait "$MOCK_PID" 2>/dev/null || true
  local args=() out="$RUN/mock.out"
  [ -n "${1:-}" ] && args=(--script "$1")
  rm -f "$out"
  "$MOCK_BIN" ${args[@]+"${args[@]}"} > "$out" 2>> "$RUN/mock.err" &
  MOCK_PID=$!
  KIT_QA_CLEANUP_PIDS+=("$MOCK_PID")
  MOCK_URL=""
  for _ in $(seq 100); do MOCK_URL="$(sed -n 's/^SAGE_CLOUD_BASE=//p' "$out" 2>/dev/null)"; [ -n "$MOCK_URL" ] && break; sleep 0.1; done
  [ -n "$MOCK_URL" ] || sage_die "mock cloud server did not start ($RUN/mock.err)"
}
if [ "$SELF_TEST" = 0 ]; then
  cargo_quiet build --release --manifest-path "$KIT/Cargo.toml" -p kit-cloud --features mock --example mock_server
  MOCK_BIN="$CARGO_TARGET_DIR/release/examples/mock_server"
  [ -x "$MOCK_BIN" ] || sage_die "kit-cloud mock_server did not build"
  start_mock "${QA_MOCK_SCRIPT:-}"
  echo "   mock cloud: $MOCK_URL"
fi

# ---------------------------------------------------------------------------------------- seed
VAULT_NAME="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["vault_name"])' "$SEED/snapshot.json")"
REPLICA="$SAGE_RUST/tests/fixtures/vaults/structural-replica"

kit_qa_suite_reset
defaults import "$QA_SUITE" "$SEED/defaults.plist"
defaults write "$QA_SUITE" sage.onboarded -bool true
defaults write "$QA_SUITE" sage.whatsnew.version -string 2.0.0     # S9 re-seeds 1.1.0
defaults write "$QA_SUITE" sage.language -string ru
defaults write "$QA_SUITE" sage.update.auto -bool false
defaults write "$QA_SUITE" sage.gen.launch -bool false
defaults write "$QA_SUITE" sage.git.autosync -bool false
kit_qa_suite_save "$RUN/seed-prefs.plist"

# make_home <home> — temp home with the snapshot installed; sets HOME_VAULT; suite restored.
make_home() {
  kit_qa_fresh_home "$1"
  "$TOOL" install --from "$SEED" --home "$1" --fake-secrets > "$1.install.log"
  HOME_VAULT="$(sed -n 's/^vault=//p' "$1.install.log")"
  [ -d "$HOME_VAULT" ] || sage_die "seeding $1 failed ($1.install.log)"
  kit_qa_suite_restore "$RUN/seed-prefs.plist"
  defaults write "$QA_SUITE" sage.vault.path -string "$HOME_VAULT"
}

# make_fresh_home <home> — a first launch (= after dev-reset): empty home, suite with QA overrides only.
make_fresh_home() {
  kit_qa_fresh_home "$1"
  kit_qa_suite_reset
  defaults write "$QA_SUITE" sage.language -string ru
  defaults write "$QA_SUITE" sage.update.auto -bool false
  defaults write "$QA_SUITE" sage.gen.launch -bool false
  HOME_VAULT=""
}

# make_replica_home <home> — seeded home whose vault is a copy of the eval structural replica.
make_replica_home() {
  make_home "$1"
  [ -d "$REPLICA" ] || sage_die "no structural replica at $REPLICA (SageEval)"
  HOME_VAULT="$1/Library/Application Support/Sage RS/Vault.noindex/structural-replica"
  rm -rf "$HOME_VAULT"
  cp -c -R "$REPLICA" "$HOME_VAULT"
  defaults write "$QA_SUITE" sage.vault.path -string "$HOME_VAULT"
}

launch_env() {
  KIT_QA_APP_ENV=("SAGE_QA=1")
  [ -n "$MOCK_URL" ] && KIT_QA_APP_ENV+=("SAGE_CLOUD_BASE=$MOCK_URL")
  local kv
  for kv in ${QA_APP_ENV:-}; do KIT_QA_APP_ENV+=("$kv"); done
}

# ------------------------------------------------------------------------------------ scenarios
# Steps are `;`-separated (one `echo` per line, joined); `~` = case-insensitive wildcard text.
BOOT="heartbeat;until:30:assert-root;first-frame;until:20:wait:idle"
FRESH_BOOT="heartbeat;until:30:assert-root;first-frame"
QA_NOTE="QA заметка"

s1() {
  echo "scenario:S1;$BOOT;until:10:assert-route:editor;until:5:assert-text:$VAULT_NAME;assert-root;assert-no-animations"
  echo ";snap:S1_vault;dump:S1_vault;heartbeat:check;quit"
}

# A new note/folder comes up for its inline rename; `tree:rename:@renaming=…` names it (a new folder
# is never the selection — that stays on the open note).
NEW_NOTE="tree:new-note:;tree:rename:@renaming=$QA_NOTE;until:5:assert-file:$QA_NOTE.md"
QA_DIR="QA папка"

s2() {
  echo "scenario:S2;$BOOT;$NEW_NOTE;snap:S2_new"
  echo ";tree:rename:$QA_NOTE.md=$QA_NOTE 2;until:5:assert-file:$QA_NOTE 2.md;until:5:assert-no-file:$QA_NOTE.md"
  # wait:1 — create_note/create_folder ignore a second create within 0.8 s (double-fire guard).
  echo ";wait:1;tree:new-folder:;tree:rename:@renaming=$QA_DIR;until:5:assert-file:$QA_DIR;tree:move:$QA_NOTE 2.md=$QA_DIR;until:5:assert-file:$QA_DIR/$QA_NOTE 2.md"
  echo ";tree:delete:$QA_DIR/$QA_NOTE 2.md;until:3:assert-delete-pending;snap:S2_confirm;cancel-delete;assert-file:$QA_DIR/$QA_NOTE 2.md"
  echo ";tree:delete:$QA_DIR/$QA_NOTE 2.md;until:3:assert-delete-pending;confirm-delete;until:5:assert-no-file:$QA_DIR/$QA_NOTE 2.md"
  echo ";until:10:wait:idle;snap:S2_done;heartbeat:check;quit"
}

s3() {
  echo "scenario:S3;$BOOT;$NEW_NOTE;open:$QA_NOTE.md;until:20:assert-editor-ready"
  echo ";editor-insert:Проверка сохранения QA;until:3:assert-editor-text:~*Проверка сохранения QA*;open:@first;until:20:assert-editor-ready"
  echo ";until:5:assert-file:$QA_NOTE.md~*Проверка сохранения QA*;open:$QA_NOTE.md;until:20:assert-editor-ready"
  echo ";external-write:$QA_NOTE.md=Изменено снаружи QA;until:10:assert-editor-text:~*Изменено снаружи QA*;snap:S3_external"
  echo ";heartbeat:check;quit"
}

s4() {
  echo "scenario:S4;$BOOT;key:cmd+f;until:3:assert-route:search;snap:S4_palette;dump:S4_palette"
  echo ";fill:field[0]=${VAULT_NAME:0:3};until:3:wait:idle;snap:S4_results;fill:field[0]=zzqa-nothing;until:3:assert-text:~*ничего*"
  echo ";focus:field[0];key:esc;until:3:assert-route:editor;heartbeat:check;quit"
}

# S5's mock plan (unless QA_MOCK_SCRIPT): a folder question answered through `list`, then text —
# the built-in mock never calls tools for an ordinary key.
S5_MOCK='{"rules": [
  {"when": {"endpoint": "chat", "last_user_contains": "Что лежит", "tool_results": 0}, "reply": {"tool_calls": [{"name": "list", "arguments": {"path": "."}}]}},
  {"when": {"endpoint": "chat", "last_user_contains": "Что лежит"}, "reply": {"text": "В этой папке есть заметки и подпапки."}}]}'
s5() {
  echo "scenario:S5;$BOOT;engine:deepseek;open-chat:@first-folder;chat-new;until:5:assert-route:chat"
  echo ";chat-send:Что лежит в этой папке?;until:120:wait:chat-idle;assert-chat:idle;assert-last-tool:*list*"
  echo ";snap:S5_answer;dump:S5_answer;heartbeat:check;quit"
}

s6() {
  echo "scenario:S6;$BOOT;engine:local;until:600:wait:model-loaded;open-chat:@first-folder;chat-new;until:5:assert-route:chat"
  echo ";chat-send:Что лежит в этой папке?;until:600:wait:chat-idle;assert-chat:idle;assert-last-tool:*list*"
  echo ";snap:S6_answer;dump:S6_answer;heartbeat:check;quit"
}

# Settings over an open note: the hidden editor must not keep CA loops (⌘J pill, skeleton) running.
s7() {
  echo "scenario:S7;$BOOT;open:@first;until:20:assert-editor-ready;route:settings;until:3:assert-route:settings;wait:0.5"
  echo ";snap:S7_settings;dump:S7_settings;assert-no-animations"
  echo ";resize:1100,800,1;snap:S7_settings_wide;click:Обновления;until:3:assert-text:Что нового в Sage 2.0;wait:0.4;snap:S7_updates"
  echo ";click:Что нового в Sage 2.0;until:3:assert-route:whats-new;wait:3.4;assert-text:после 20 ответов;snap:S7_replay;assert-no-animations"
  echo ";key:esc;until:3:assert-route:settings;route:editor;until:3:assert-route:editor;heartbeat:check;quit"
}

# The onboarding background keeps 1.1.0's 16 s repeat-forever blob drift on the render server
# (approved, W18): S8 allows exactly that loop once the entrance has settled.
s8() {
  echo "scenario:S8;$FRESH_BOOT;until:10:assert-route:onboarding;wait:2;snap:S8_onboarding;dump:S8_onboarding;assert-no-animations:loop=16"
  echo ";heartbeat:check;quit"
}

s9() {
  echo "scenario:S9;$BOOT;until:10:assert-route:whats-new;wait:3.4;assert-text:после 20 ответов;snap:S9_whats_new;dump:S9_whats_new"
  echo ";assert-no-animations;click:Попробовать в чате;until:3:assert-route:chat"
  echo ";heartbeat:check;quit"
}

s10a() {
  echo "scenario:S10;$BOOT;$NEW_NOTE;open:$QA_NOTE.md;until:20:assert-editor-ready"
  echo ";editor-insert:Сохранить при выходе QA;quit"
}
s10b() {
  echo "scenario:S10-relaunch;$BOOT;assert-file:$QA_NOTE.md~*Сохранить при выходе QA*;heartbeat:check;quit"
}

s11() {
  echo "scenario:S11;$BOOT;deeplink:sage-rs://open?path=$(python3 -c 'import sys,urllib.parse;print(urllib.parse.quote(sys.argv[1]))' "$HOME_VAULT/$QA_NOTE.md")"
  echo ";until:10:assert-route:editor;until:10:assert-editor-ready;snap:S11_deeplink;heartbeat:check;quit"
}

s12() {
  echo "scenario:S12;$BOOT;resize:1400,900,30;assert-root;assert-no-animations;snap:S12_big;resize:920,600,30;assert-root;snap:S12_min"
  echo ";route:chat;resize:1400,900,30;assert-root;resize:920,600,30;snap:S12_chat_min"
  echo ";route:settings;resize:1400,900,30;assert-root;resize:920,600,30;snap:S12_settings_min;heartbeat:check;quit"
}

# E / EL: mandatory and conversational scenarios through the chat UI, one launch per scenario on a
# fresh copy of the structural replica (multi-turn scenarios share texts like «да»). On mock cloud
# the mock serves that scenario's reference plan (`sage-eval mock-script --per-scenario-dir`);
# afterwards `sage-eval grade-ui` grades what the app persisted against the pristine replica.
eval_steps() {  # <engine> → one line per scenario: <id>\t<steps>
  python3 - "$SAGE_RUST/crates/sage-eval/scenarios" "$1" <<'PY'
import pathlib, sys, tomllib
root, engine = pathlib.Path(sys.argv[1]), sys.argv[2]
wait = 600 if engine == "local" else 180
clean = lambda s: s.replace(";", ",").replace("\n", " ").replace("\t", " ").strip()
for f in sorted(root.rglob("*.toml")):
    for s in tomllib.loads(f.read_text()).get("scenario", []):
        if not {"mandatory", "conversation"}.intersection(s.get("tags", [])):
            continue
        # Scope like the eval: the open note (editor + chat on that file), else the folder, else the vault.
        steps = [f"open:{s['note']};until:20:assert-editor-ready;open-chat:{s['note']}"] if s.get("note") \
            else [f"open-chat:{s['cwd']}" if s.get("cwd") else "open-chat:@root"]
        steps.append("chat-new;until:5:assert-route:chat")
        for t in s.get("turn", []):
            steps.append(f"chat-send:{clean(t['user'])}")
            # `confirm = approve|deny`: the turn waits on the chat's confirm dock — answer it like the
            # user (ru UI: «Удалить в Корзину» for deletes, «Подтвердить» otherwise; «Отмена» = deny).
            if t.get("confirm") in ("approve", "deny"):
                delete = any(r.get("tool") == "delete" for r in t.get("reference", []))
                label = "Отмена" if t["confirm"] == "deny" else ("Удалить в Корзину" if delete else "Подтвердить")
                steps.append(f"until:{wait}:assert-text:{label};click:{label}")
            steps.append(f"until:{wait}:wait:chat-idle;assert-chat:idle")
        steps.append(f"snap:E_{s['id']}")
        print(f"{s['id']}\t{';'.join(steps)}")
PY
}

run_eval() {  # <scenario dir> <engine>
  local dir="$1" engine="$2" id steps home boot ids=""
  cargo_quiet build --release -p sage-eval
  local EVAL="$CARGO_TARGET_DIR/release/sage-eval"
  [ -x "$EVAL" ] || sage_die "sage-eval did not build"
  if [ "$engine" = deepseek ]; then
    "$EVAL" mock-script --scenarios mandatory,conversation --per-scenario-dir "$dir/mock-scripts" --out "$dir/mock-rules.json" > "$dir/mock-script.log" 2>&1 \
      || sage_die "sage-eval mock-script failed ($dir/mock-script.log)"
  fi
  boot="$BOOT;engine:$engine"
  [ "$engine" = local ] && boot="$boot;until:600:wait:model-loaded"
  eval_steps "$engine" > "$dir/eval-steps.tsv"
  [ -s "$dir/eval-steps.tsv" ] || { echo "   no mandatory eval scenarios found" >&2; return 0; }
  while IFS="$(printf '\t')" read -r id steps; do
    home="$dir/$id/home"
    mkdir -p "$dir/$id"
    make_replica_home "$home"
    cp -c -R "$REPLICA" "$dir/$id/base"
    if [ "$engine" = deepseek ]; then start_mock "$dir/mock-scripts/$id.json"; fi
    launch_env
    echo "== E $id"
    kit_qa_run_app "$dir/$id" "$home" "scenario:E-$id;$boot;$steps;heartbeat:check;quit" 1800
    # grade-ui reads <vaults>/<scenario-id>/ = the vault after the scenario, sessions = the app's chats dir.
    mkdir -p "$dir/$id/vaults"
    cp -c -R "$HOME_VAULT" "$dir/$id/vaults/$id"
    if ! "$EVAL" grade-ui --vaults "$dir/$id/vaults" --base "$dir/$id/base" --sessions "$home/Library/Application Support/Sage RS/chats" \
         --scenarios "$id" --out "$dir/$id/eval-report.json" > "$dir/$id/eval-grade.txt" 2>&1; then
      python3 - "$dir/$id/results.jsonl" "$dir/$id/eval-grade.txt" "$id" <<'PY'
import json, sys, time
path, grade, sid = sys.argv[1:]
open(path, "a").write(json.dumps({"t": time.time(), "scenario": f"E-{sid}", "i": 9000, "step": "eval:grade-ui", "ok": False,
    "detail": open(grade).read()[-1500:], "ms": 0, "gap_ms": None}) + "\n")
PY
    fi
    ids="$ids $id"
    [ "$KIT_QA_SCREEN_ABORT" = 1 ] && break
  done < "$dir/eval-steps.tsv"
  [ "$engine" = deepseek ] && start_mock "${QA_MOCK_SCRIPT:-}"
  echo "   eval through the UI ($engine):$(echo "$ids" | wc -w | tr -d ' ') scenario(s)"
}

# ---------------------------------------------------------------------------------- self-test
# The probe's expected outcomes: P1 passes; P2 (defaults leak), P3 (main-thread stall) and P4
# (window on screen) must each be caught by the harness.
self_test() {
  local dir home
  p() { echo "$1" | kit_qa_join; }
  for scn in P1 P2 P3 P4; do
    dir="$RUN/$scn"; home="$dir/home"
    rm -rf "$dir"; mkdir -p "$dir"
    make_home "$home"
    launch_env
    echo "== $scn"
    case "$scn" in
      P1) kit_qa_run_app "$dir" "$home" "scenario:P1;heartbeat;until:10:assert-text:Sage QA probe;click:Count;until:2:assert-text:count 1;click:Count;until:2:assert-text:count 2;snap:P1;dump:P1;wait:1;heartbeat:check;quit" 60 ;;
      P2) kit_qa_run_app "$dir" "$home" "scenario:P2;heartbeat;until:10:assert-text:Sage QA probe;probe-write-own-domain;quit" 60 ;;
      P3) kit_qa_run_app "$dir" "$home" "scenario:P3;heartbeat;until:10:assert-text:Sage QA probe;probe-stall-later:600;wait:2;heartbeat:check;quit" 60 ;;
      P4) kit_qa_run_app "$dir" "$home" "scenario:P4;until:10:assert-text:Sage QA probe;probe-speck;wait:5;quit" 60 ;;
    esac
    echo "$KIT_QA_STATUS" > "$dir/status.txt"
  done
  sage_drop_domain "$BUNDLE_ID"    # the probe's own domain: P1 runs + P2's deliberate leak
  python3 - "$RUN" <<'PY'
import json, pathlib, sys
run = pathlib.Path(sys.argv[1])
def rows(s):  # step rows (the runner's final {"done": true} line has no step)
    p = run / s / "results.jsonl"
    return [r for r in (json.loads(l) for l in p.read_text().splitlines() if l.strip()) if "step" in r] if p.exists() else []
def status(s):
    return (run / s / "status.txt").read_text().strip()
checks = [
    ("P1 normal run passes (hidden launch, temp home, verbs, snap, heartbeat, quit)",
     status("P1") == "exited" and rows("P1") and all(r["ok"] for r in rows("P1"))),
    ("P1 seeded home holds the snapshot (vault clone + fake key)",
     any((run / "P1/home/Library/Application Support/Sage RS/Vault.noindex").iterdir())
     and (run / "P1/home/Library/Application Support/Sage RS/Secrets").exists()),
    ("P2 defaults guard catches a write to a guarded domain",
     any(r["step"] == "guard:user-defaults-unchanged" and not r["ok"] for r in rows("P2"))),
    ("P3 stall detector fails heartbeat:check on a 600 ms main-thread block",
     any(r["step"] == "heartbeat:check" and not r["ok"] for r in rows("P3"))),
    ("P4 screen guard kills the app when a window reaches a display",
     status("P4") == "screen-guard-abort" and any(r["step"] == "screen-guard" for r in rows("P4"))),
]
for what, ok in checks:
    print(f"   [{'ok' if ok else 'FAIL'}] {what}")
(run / "self-test.json").write_text(json.dumps([{"check": w, "ok": bool(o)} for w, o in checks], ensure_ascii=False, indent=1))
sys.exit(0 if all(o for _, o in checks) else 1)
PY
}

# -------------------------------------------------------------------------------------- run
if [ "$SELF_TEST" = 1 ]; then
  GUARD_BEFORE="$(defaults export "$SAGE_PROD_DOMAIN" - 2>/dev/null | shasum -a 256)/$(defaults export "$SAGE_DEV_DOMAIN" - 2>/dev/null | shasum -a 256)"
  set +e
  self_test; rc=$?
  set -e
  kit_qa_report "$RUN" >/dev/null 2>&1 || true
  GUARD_AFTER="$(defaults export "$SAGE_PROD_DOMAIN" - 2>/dev/null | shasum -a 256)/$(defaults export "$SAGE_DEV_DOMAIN" - 2>/dev/null | shasum -a 256)"
  [ "$GUARD_BEFORE" = "$GUARD_AFTER" ] && echo "   [ok] com.sage.app / com.sage.app.rs unchanged by the self-test" || { echo "   [FAIL] a protected domain changed"; rc=1; }
  kit_qa_cleanup
  sage_drop_domain "$QA_SUITE"
  KIT_QA_CLEANUP_PIDS=()
  [ ! -e "$APP" ] && echo "   [ok] app copy unregistered + deleted ($APP)" || { echo "   [FAIL] app copy left at $APP"; rc=1; }
  if "$KIT_LSREGISTER" -dump 2>/dev/null | grep -q "$RUN"; then echo "   [FAIL] LaunchServices still lists a copy under $RUN"; rc=1; else echo "   [ok] no LaunchServices record under the run dir"; fi
  [ -z "$(mdfind -onlyin "$RUN" 'kMDItemContentType == "com.apple.application-bundle"' 2>/dev/null)" ] && echo "   [ok] Spotlight: no app bundle indexed under the run dir" || { echo "   [FAIL] Spotlight indexed an app bundle"; rc=1; }
  echo "→ $RUN/report.html (self-test: expected failures P2–P4 are the guards working)"
  exit $rc
fi

IFS=',' read -r -a LIST <<< "$SCENARIOS"
for scn in "${LIST[@]}"; do
  dir="$RUN/$scn"; home="$dir/home"
  rm -rf "$dir"; mkdir -p "$dir"
  case "$scn" in
    F*|S8) make_fresh_home "$home" ;;
    E|EL) : ;;   # run_eval makes one replica home per eval scenario
    *) make_home "$home" ;;
  esac
  launch_env
  echo "== $scn"
  case "$scn" in
    S1) kit_qa_run_app "$dir" "$home" "$(s1 | kit_qa_join)" ;;
    S2) kit_qa_run_app "$dir" "$home" "$(s2 | kit_qa_join)" ;;
    S3) kit_qa_run_app "$dir" "$home" "$(s3 | kit_qa_join)" ;;
    S4) kit_qa_run_app "$dir" "$home" "$(s4 | kit_qa_join)" ;;
    S5)
      if [ -z "${QA_MOCK_SCRIPT:-}" ]; then
        printf '%s\n' "$S5_MOCK" > "$dir/mock-rules.json"
        start_mock "$dir/mock-rules.json"; launch_env
      fi
      kit_qa_run_app "$dir" "$home" "$(s5 | kit_qa_join)"
      if [ -z "${QA_MOCK_SCRIPT:-}" ]; then start_mock; fi ;;
    S6) kit_qa_run_app "$dir" "$home" "$(s6 | kit_qa_join)" 1500 ;;
    S7) kit_qa_run_app "$dir" "$home" "$(s7 | kit_qa_join)" ;;
    S8) kit_qa_run_app "$dir" "$home" "$(s8 | kit_qa_join)" ;;
    S9)
      defaults write "$QA_SUITE" sage.whatsnew.version -string 1.1.0
      kit_qa_run_app "$dir" "$home" "$(s9 | kit_qa_join)" ;;
    S10)
      kit_qa_run_app "$dir/1-quit" "$home" "$(s10a | kit_qa_join)" 120
      [ "$KIT_QA_SCREEN_ABORT" = 1 ] || kit_qa_run_app "$dir/2-relaunch" "$home" "$(s10b | kit_qa_join)" ;;
    S11)
      : > "$HOME_VAULT/$QA_NOTE.md"
      kit_qa_run_app "$dir" "$home" "$(s11 | kit_qa_join)" ;;
    S12) kit_qa_run_app "$dir" "$home" "$(s12 | kit_qa_join)" ;;
    E) run_eval "$dir" deepseek ;;
    EL) run_eval "$dir" local ;;
    X*|F*)
      [ -n "${QA_ACTIONS:-}" ] || sage_die "$scn needs QA_ACTIONS"
      for kv in ${QA_DEFAULTS:-}; do defaults write "$QA_SUITE" "${kv%%=*}" -string "${kv#*=}"; done
      boot="$BOOT"; case "$scn" in F*) boot="$FRESH_BOOT" ;; esac
      kit_qa_run_app "$dir" "$home" "scenario:$scn;$boot;$QA_ACTIONS" ;;
    *) sage_die "unknown scenario $scn" ;;
  esac
  if [ "$KIT_QA_SCREEN_ABORT" = 1 ]; then
    echo "!! screen guard: a window of the copy reached a display — run aborted after $scn" >&2
    break
  fi
done

set +e
kit_qa_report "$RUN"
rc=$?
set -e
case "$SCENARIOS" in X*|F*) ;; *) cp "$RUN/report.html" "$QA_ROOT/latest-report.html" ;; esac
sage_drop_domain "$QA_SUITE"
echo "→ $RUN/report.html"
exit $rc

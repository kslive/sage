# shellcheck shell=bash
# kit scripts/lib/mem-bench.sh — memory/CPU bench mechanics for a kit app's real bundle (ported
# from ember-rs rust/scripts/mem-bench.sh; the scenarios, data seeding and mock services stay in
# the app's own script). Sourced (bash 3.2 compatible), never executed; sources live-qa.sh (same
# config, same guarded hidden launch).
#
# Usage (the app's scripts/mem-bench.sh):
#
#   APP_NAME="Sage RS"; BUNDLE_ID="com.sage.app.rs"; APP_ENV_PREFIX="SAGE"   # see live-qa.sh
#   QA_SUITE="com.sage.app.rs.MemoryBench"                                   # optional bench suite
#   source "$KIT/scripts/lib/mem-bench.sh"
#
#   kit_bench_init "$OUT" "$APP_SRC"     # OUT under *.noindex or $TMPDIR: app copy, probe.py,
#                                        # results.tsv, screen guard, cleanup trap, launch lock
#   kit_qa_suite_reset; defaults write "$QA_SUITE" …; kit_qa_fresh_home "$home" (or clone a seed)
#   KIT_QA_APP_ENV=("SAGE_BENCH_AUDIO=…")                 # extra env of this launch (optional)
#   kit_bench_launch idle "$home" "route:home;wait:30;mark:idle30;wait:900"
#   kit_bench_wait_mark idle idle30 900 && kit_bench_snapshot idle idle30 1   # 1 = final sample
#   kit_bench_finish idle                # stops the app, defaults guard, phase-peaks.tsv
#   kit_bench_passive "$(pgrep -nf '^/Applications/Sage.app/Contents/MacOS/Sage$')" installed-app
#   kit_bench_curve "$OUT/soak/timeline.tsv" > "$OUT/soak/curve.tsv"
#   column -t -s $'\t' "$OUT/results.tsv"
#
# Each launch: hidden (`open -n -g -j`), temp home, the bench suite, <PREFIX>_NO_PROMPTS=1, the
# step script in <PREFIX>_DEV_ACTIONS (`mark:<label>` → <out>/<scenario>/marks.txt), screen guard
# and defaults guard exactly like live QA. A 4 Hz sampler records phys_footprint (what Activity
# Monitor's "Memory" shows) of the app and of the helper processes it is responsible for (WebKit),
# main-thread and process CPU (proc_pid_rusage / proc_pidinfo: never suspends the app) into
# <scenario>/timeline.tsv. A snapshot adds `footprint` categories; the final one of a scenario
# also `vmmap --summary`, heap class counts and `leaks` (they suspend the app for seconds).
# `kit_bench_passive` only reads a running process (e.g. the owner's installed app): it never
# launches, drives or suspends it.

[ -n "${KIT_LIB_MEM_BENCH_SH:-}" ] && return 0
KIT_LIB_MEM_BENCH_SH=1

# shellcheck source=live-qa.sh
. "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)/live-qa.sh"

KIT_BENCH_SAMPLER=""

# kit_bench_init <out dir> <app src> — like kit_qa_init, plus $PROBE (probe.py) and $RESULTS.
kit_bench_init() {
  kit_qa_init "$1" "$2"
  OUT="$RUN"
  PROBE="$OUT/probe.py"
  cat > "$PROBE" <<'PY'
import ctypes, json, os, subprocess, sys, time
libc = ctypes.CDLL('/usr/lib/libSystem.B.dylib')
libc.responsibility_get_pid_responsible_for_pid.restype = ctypes.c_int
libc.responsibility_get_pid_responsible_for_pid.argtypes = [ctypes.c_int]
class RU(ctypes.Structure):
    _fields_ = [("uuid", ctypes.c_uint8 * 16)] + [(n, ctypes.c_uint64) for n in (
        "user_time", "system_time", "pkg_idle_wkups", "interrupt_wkups", "pageins", "wired_size", "resident_size",
        "phys_footprint", "proc_start_abstime", "proc_exit_abstime", "child_user_time", "child_system_time",
        "child_pkg_idle_wkups", "child_interrupt_wkups", "child_pageins", "child_elapsed_abstime", "diskio_bytesread",
        "diskio_byteswritten", "qos_default", "qos_maintenance", "qos_background", "qos_utility", "qos_legacy",
        "qos_user_initiated", "qos_user_interactive", "billed_system_time", "serviced_system_time", "logical_writes",
        "lifetime_max_phys_footprint", "instructions", "cycles", "billed_energy", "serviced_energy",
        "interval_max_phys_footprint", "runnable_time")]
class TI(ctypes.Structure):
    _fields_ = [("user", ctypes.c_uint64), ("system", ctypes.c_uint64)] + [(n, ctypes.c_int32) for n in (
        "cpu_usage", "policy", "run_state", "flags", "sleep_time", "curpri", "priority", "maxpriority")] + [
        ("name", ctypes.c_char * 64)]
class TB(ctypes.Structure):
    _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]
tb = TB(); libc.mach_timebase_info(ctypes.byref(tb))
def main_cpu_ms(pid):   # CPU time of the main thread (first in PROC_PIDLISTTHREADS), ns → ms
    ids = (ctypes.c_uint64 * 1024)()
    n = libc.proc_pidinfo(pid, 6, ctypes.c_uint64(0), ids, ctypes.sizeof(ids))
    if n <= 0:
        return 0.0
    ti = TI()
    if libc.proc_pidinfo(pid, 5, ctypes.c_uint64(ids[0]), ctypes.byref(ti), ctypes.sizeof(ti)) <= 0:
        return 0.0
    return (ti.user + ti.system) / 1e6
def cpu_ms(r):          # whole-process CPU from rusage (mach time units)
    return (r.user_time + r.system_time) * tb.numer / tb.denom / 1e6
def ru(pid):
    r = RU()
    return r if libc.proc_pid_rusage(pid, 4, ctypes.byref(r)) == 0 else None
def helpers(pid):
    out = subprocess.run(["ps", "-axo", "pid=,comm="], capture_output=True, text=True).stdout
    res = []
    for line in out.splitlines():
        p, _, comm = line.strip().partition(" ")
        p = int(p)
        if p != pid and libc.responsibility_get_pid_responsible_for_pid(p) == pid:
            res.append((p, os.path.basename(comm.strip())))
    return res
MB = 1 / 2**20
cmd = sys.argv[1]
if cmd == "now":            # pid → JSON
    pid = int(sys.argv[2]); r = ru(pid)
    hs = [(p, n, (ru(p).phys_footprint if ru(p) else 0)) for p, n in helpers(pid)]
    print(json.dumps({"app_mb": r.phys_footprint * MB if r else None,
                      "app_peak_mb": r.lifetime_max_phys_footprint * MB if r else None,
                      "helpers": [{"pid": p, "name": n, "mb": b * MB} for p, n, b in hs],
                      "helpers_mb": sum(b for *_, b in hs) * MB}))
elif cmd == "row":          # probe JSON scenario label → results.tsv row
    d = json.load(open(sys.argv[2]))
    print(f"{sys.argv[3]}\t{sys.argv[4]}\t{d['app_mb']:.1f}\t{d['app_peak_mb']:.1f}\t{len(d['helpers'])}\t{d['helpers_mb']:.1f}\t{d['app_mb'] + d['helpers_mb']:.1f}")
elif cmd == "sample":       # pid interval file → TSV until pid exits
    pid, every, path = int(sys.argv[2]), float(sys.argv[3]), sys.argv[4]
    hs, n = [], 0
    with open(path, "w", buffering=1) as f:
        f.write("t\tapp_mb\thelpers_mb\thelpers\tmain_cpu_ms\tcpu_ms\n")
        while True:
            r = ru(pid)
            if r is None:
                break
            if n % 8 == 0:
                hs = [p for p, _ in helpers(pid)]
            hb = sum(x.phys_footprint for x in map(ru, hs) if x)
            f.write(f"{time.time():.3f}\t{r.phys_footprint * MB:.1f}\t{hb * MB:.1f}\t{len(hs)}\t{main_cpu_ms(pid):.1f}\t{cpu_ms(r):.1f}\n")
            n += 1
            time.sleep(every)
elif cmd == "phase-peaks":  # timeline marks → per-phase peaks and CPU (main thread / process)
    rows = [l.split("\t") for l in open(sys.argv[2]).read().splitlines()[1:]]
    rows = [tuple(map(float, r)) for r in rows if len(r) == 6]
    marks = [l.rsplit(" ", 1) for l in open(sys.argv[3]).read().splitlines() if l.strip()]
    marks = [(m, float(t)) for m, t in marks]
    print("phase\tsecs\tapp_peak_mb\ttotal_peak_mb\tmain_cpu_ms\tcpu_ms")
    for i, (m, t0) in enumerate(marks):
        t1 = marks[i + 1][1] if i + 1 < len(marks) else float("inf")
        seg = [r for r in rows if t0 <= r[0] < t1]
        if not seg:
            continue
        before = [r for r in rows if r[0] < t0]
        base = before[-1] if before else seg[0]
        dur = (t1 if t1 != float("inf") else seg[-1][0]) - t0
        print(f"{m}\t{dur:.1f}\t{max(r[1] for r in seg):.1f}\t{max(r[1] + r[2] for r in seg):.1f}"
              f"\t{seg[-1][4] - base[4]:.0f}\t{seg[-1][5] - base[5]:.0f}")
elif cmd == "curve":        # timeline → one row every 30 s + peak
    rows = [l.split("\t") for l in open(sys.argv[2]).read().splitlines()[1:]]
    rows = [(float(r[0]), float(r[1]), float(r[2])) for r in rows if len(r) >= 3]
    print("min\tapp_mb\thelpers_mb")
    if rows:
        t0, nxt = rows[0][0], rows[0][0]
        for t, a, h in rows:
            if t >= nxt:
                print(f"{(t - t0) / 60:.1f}\t{a:.1f}\t{h:.1f}")
                nxt += 30
        print(f"peak\t{max(a for _, a, _ in rows):.1f}\t{max(h for *_, h in rows):.1f}")
PY
  RESULTS="$OUT/results.tsv"
  [ -f "$RESULTS" ] || printf "scenario\tsample\tapp_mb\tapp_peak_mb\thelpers\thelpers_mb\ttotal_mb\n" > "$RESULTS"
}

# kit_bench_launch <scenario> <home> <actions> — guarded hidden launch (kit_qa_launch) into
# $OUT/<scenario>/ plus the 4 Hz sampler; KIT_QA_PID is the app.
kit_bench_launch() {
  local dir="$OUT/$1"
  rm -rf "$dir/snaps" "$dir/marks.txt" "$dir/results.jsonl"
  mkdir -p "$dir"
  KIT_BENCH_START="$(date '+%Y-%m-%d %H:%M:%S')"
  KIT_BENCH_HOME="$2"
  kit_qa_export_domains "$dir" before
  KIT_BENCH_USER_APP="$(kit_qa_user_app_pids)"
  echo "== $1: launching $(basename "$APP") (home $2)"
  kit_qa_launch "$dir" "$2" "$3" || { echo "app did not start" >&2; return 1; }
  echo "   pid $KIT_QA_PID"
  python3 "$PROBE" sample "$KIT_QA_PID" 0.25 "$dir/timeline.tsv" &
  KIT_BENCH_SAMPLER=$!
  KIT_QA_CLEANUP_PIDS+=("$KIT_BENCH_SAMPLER")
}

# kit_bench_wait_mark <scenario> <label> <timeout s> — 0 once `mark:<label>` was written.
kit_bench_wait_mark() {
  local marks="$OUT/$1/marks.txt" deadline=$(( $(date +%s) + $3 ))
  while [ "$(date +%s)" -lt "$deadline" ]; do
    grep -q "^$2 " "$marks" 2>/dev/null && return 0
    kill -0 "$KIT_QA_PID" 2>/dev/null || { echo "app exited before mark $2" >&2; return 1; }
    sleep 0.5
  done
  echo "timeout waiting for mark $2" >&2
  return 1
}

# kit_bench_snapshot <scenario> <label> <final 0|1> — probe + footprint (+ vmmap/heap/leaks when
# final) of the running app → $OUT/<scenario>/<label>.* and a results.tsv row. Optional
# KIT_BENCH_HEAP_CLASSES (egrep alternation) selects the heap classes to keep.
kit_bench_snapshot() {
  local dir="$OUT/$1" label="$2" pid="$KIT_QA_PID"
  python3 "$PROBE" now "$pid" > "$dir/$label.probe.json"
  footprint -p "$pid" > "$dir/$label.footprint.txt" 2>&1 || true
  if [ "$3" = 1 ]; then
    vmmap --summary "$pid" > "$dir/$label.vmmap.txt" 2>&1 || true
    local classes="${KIT_BENCH_HEAP_CLASSES:-WKWebView|NSScrollView|NSClipView|CALayer|NSView|_NSViewBackingLayer|NSWindow|CATextLayer|CAShapeLayer|NSTextView|NSTimer|__NSCFTimer}"
    heap "$pid" 2>/dev/null | grep -E "^ +[0-9]+ +[0-9]+ +[0-9.]+ +($classes)\b" > "$dir/$label.heap.txt" || true
    leaks "$pid" > "$dir/$label.leaks.txt" 2>&1 || true
  fi
  python3 "$PROBE" row "$dir/$label.probe.json" "$1" "$label" >> "$RESULTS"
  tail -1 "$RESULTS"
  if [ "$3" = 1 ]; then grep -m1 "leaks for" "$dir/$label.leaks.txt" || true; fi
}

# kit_bench_finish <scenario> [hold] — stops the app (or leaves it running with `hold`), stops the
# sampler, runs the defaults guard and writes phase-peaks.tsv; collects os.log/panic.log.
kit_bench_finish() {
  local dir="$OUT/$1"
  if [ "${2:-}" = hold ]; then
    echo "   holding pid $KIT_QA_PID (kill it when done)"
    kill "$KIT_BENCH_SAMPLER" 2>/dev/null || true
    KIT_QA_PID=""
  else
    kill "$KIT_QA_PID" 2>/dev/null || true
    local n=0
    while kill -0 "$KIT_QA_PID" 2>/dev/null && [ "$n" -lt 50 ]; do sleep 0.2; n=$(( n + 1 )); done
    kill -9 "$KIT_QA_PID" 2>/dev/null || true
    wait "$KIT_BENCH_SAMPLER" 2>/dev/null || true
    KIT_QA_PID=""
  fi
  KIT_BENCH_SAMPLER=""
  kit_qa_collect "$dir" "$KIT_BENCH_HOME" "$KIT_BENCH_START" >/dev/null
  local failed
  failed="$(kit_qa_defaults_guard "$dir" "$KIT_BENCH_USER_APP")"
  [ "$failed" = 0 ] || echo "!! $1: a guarded defaults domain changed (see $dir/user-defaults.diff)" >&2
  if grep -q '"step": *"screen-guard"' "$dir/results.jsonl" 2>/dev/null; then
    KIT_QA_SCREEN_ABORT=1
    echo "!! $1: screen guard — a window reached a display; app killed" >&2
  fi
  [ -s "$dir/marks.txt" ] && python3 "$PROBE" phase-peaks "$dir/timeline.tsv" "$dir/marks.txt" > "$dir/phase-peaks.tsv"
  return 0
}

# kit_bench_passive <pid> <label> — read-only phys_footprint of an already running process (never
# launched, driven or suspended) → results.tsv row `passive <label>`. No-op for an empty pid.
kit_bench_passive() {
  [ -n "$1" ] || return 0
  python3 "$PROBE" now "$1" > "$OUT/$2.probe.json"
  python3 "$PROBE" row "$OUT/$2.probe.json" "$2" passive >> "$RESULTS"
}

# kit_bench_curve <timeline.tsv> — one row every 30 s (minutes, app MB, helpers MB) + the peak.
kit_bench_curve() {
  python3 "$PROBE" curve "$1"
}

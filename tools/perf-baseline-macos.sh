#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="${PERF_BASELINE_ROOT:-$(cd "$SCRIPT_DIR/.." && pwd)}"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:/usr/local/bin:/opt/homebrew/bin:$PATH"

WARMUP_S="${PERF_BASELINE_WARMUP_S:-2}"
DURATION_S="${PERF_BASELINE_DURATION_S:-10}"
IDLE_DURATION_S="${PERF_BASELINE_IDLE_DURATION_S:-10}"
RUNS="${PERF_BASELINE_RUNS:-1}"
TIMEOUT_S="${PERF_BASELINE_TIMEOUT_S:-900}"
REFRESH_HZ="${PERF_BASELINE_REFRESH_HZ:-0}"
GUI_MODE="${PERF_BASELINE_GUI_MODE:-auto}"
HOST_LABEL="${PERF_BASELINE_HOST:-macos-dev}"
PLATFORM="macos"
PROFILE="release"
REPRESENTATIVE="false"
GIT_HEAD=""; GIT_BRANCH=""; GIT_DIRTY="false"; RUSTC=""; CARGO=""
RUN_DIR=""; FRAGMENT_DIR="$ROOT/target/perf-baseline/fragments"
ATTEMPTS=(); LAUNCH_METHOD=""

log() { printf 'perf-baseline-macos: %s\n' "$*"; }

placeholder() {
    local value="$1"
    printf '%s' "${value/$ROOT/<repo>}"
}

emit_blocked() {
    local reason="$1"
    local out="$FRAGMENT_DIR/$PLATFORM.json"
    mkdir -p "$FRAGMENT_DIR" 2>/dev/null || true
    local sanitized_attempts=()
    for item in "${ATTEMPTS[@]:-}"; do sanitized_attempts+=("${item//$ROOT/<repo>}"); done
    python3 - "$out" "$PLATFORM" "$reason" "$GIT_HEAD" "$GIT_BRANCH" "$GIT_DIRTY" "$HOST_LABEL" "${sanitized_attempts[@]}" <<'PY' 2>/dev/null || true
import json, sys, datetime
out, platform, reason, head, branch, dirty, host = sys.argv[1:8]
attempts = sys.argv[8:]
bundle = {
    "schema_version": 1, "platform": platform, "status": "blocked",
    "captured_at": datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),
    "git_head": head, "git_branch": branch, "git_dirty": dirty == "true",
    "cargo_profile": "", "representative": False,
    "representative_reason": "blocked capture; macOS Intel Iris Plus integrated GPU is below PLAN section 7 reference hardware (open-decisions OD-2)",
    "features": [], "reason": reason, "attempts": attempts,
    "machine": {"host": host},
    "limitations": ["blocked capture: see reason", "open-decisions OD-2: macOS Intel Iris Plus is not PLAN section 7 reference hardware"],
}
with open(out, "w", encoding="utf-8") as handle:
    json.dump(bundle, handle, indent=2)
print("PERF_BASELINE_FRAGMENT_BEGIN")
print(json.dumps(bundle, separators=(",", ":")))
print("PERF_BASELINE_FRAGMENT_END")
PY
    echo "perf-baseline-macos: BLOCKED $reason" >&2
    exit 1
}

fail() {
    log "FAIL $*"
    emit_blocked "$*"
}

trap 'fail "unexpected failure at line $LINENO"' ERR

for tool in cargo git rustc python3 sudo; do
    command -v "$tool" >/dev/null 2>&1 || fail "missing required tool: $tool"
done

GIT_HEAD="$(git rev-parse HEAD)"
GIT_BRANCH="$(git branch --show-current)"
if [ -n "$(git status --porcelain | head -n 1)" ]; then GIT_DIRTY="true"; fi
RUSTC="$(rustc -V)"
CARGO="$(cargo -V)"

STAMP="$(date -u +%Y%m%dT%H%M%SZ)"
SHA8="${GIT_HEAD:0:8}"
RUN_DIR="$ROOT/target/perf-baseline/${STAMP}-${SHA8}"
mkdir -p "$RUN_DIR" "$FRAGMENT_DIR" "$ROOT/target/perf-baseline/macos"
printf '%s\n' "$(placeholder "$RUN_DIR")" > "$ROOT/target/perf-baseline/macos/latest.txt"
LOG="$RUN_DIR/run.log"

log "cargo build (release)"
ATTEMPTS+=("cargo build --release -p ui_core --example demo --features perf-probe")
if ! cargo build --release -p ui_core --example demo --features perf-probe >> "$LOG" 2>&1; then
    log "release build failed; falling back to debug (representative=false)"
    PROFILE="debug"
    ATTEMPTS+=("cargo build -p ui_core --example demo --features perf-probe")
    cargo build -p ui_core --example demo --features perf-probe >> "$LOG" 2>&1 || fail "debug build failed"
fi
EXE="$ROOT/target/$PROFILE/examples/demo"
[ -x "$EXE" ] || fail "missing example binary: <repo>/target/$PROFILE/examples/demo"

run_with_timeout() {
    local secs="$1"; shift
    local out_file="$1"; shift
    local err_file="$1"; shift
    "$@" > "$out_file" 2> "$err_file" &
    local pid=$!
    local deadline=$(( $(date +%s) + secs ))
    while kill -0 "$pid" 2>/dev/null; do
        if [ "$(date +%s)" -ge "$deadline" ]; then
            kill -9 "$pid" 2>/dev/null || true
            wait "$pid" 2>/dev/null || true
            return 124
        fi
        sleep 0.2
    done
    wait "$pid"
    return $?
}

run_gui_open() {
    local json="$1" stdout="$2" stderr="$3"
    local command_file="$RUN_DIR/gui-run.command"
    local rc_file="$RUN_DIR/gui-run.rc"
    rm -f "$rc_file"
    {
        printf '#!/bin/bash\n'
        printf 'cd %q\n' "$ROOT"
        printf '%q --perf-baseline --scenario all --warmup-s %s --duration-s %s --refresh-hz %s --out %q > %q 2> %q\n' "$EXE" "$WARMUP_S" "$DURATION_S" "$REFRESH_HZ" "$json" "$stdout" "$stderr"
        printf 'echo $? > %q\n' "$rc_file"
    } > "$command_file"
    chmod +x "$command_file"
    ATTEMPTS+=("open -a Terminal <repo>/target/perf-baseline/<stamp>-<sha>/gui-run.command (LaunchServices GUI session)")
    open -a Terminal "$command_file"
    local waited=0
    while [ ! -f "$rc_file" ]; do
        sleep 1
        waited=$((waited + 1))
        if [ "$waited" -gt "$TIMEOUT_S" ]; then return 124; fi
    done
    cat "$rc_file"
}

cputime_to_seconds() {
    python3 - "$1" <<'PY'
import sys
text = sys.argv[1].strip()
days = 0
if "-" in text:
    day_part, text = text.split("-", 1)
    days = int(day_part)
parts = [float(part) for part in text.split(":")]
seconds = parts[-1]
if len(parts) >= 2:
    seconds += parts[-2] * 60
if len(parts) >= 3:
    seconds += parts[-3] * 3600
print(round(days * 86400 + seconds, 6))
PY
}

sample_powermetrics() {
    sudo -n powermetrics -n 1 -i 500 -s tasks 2>/dev/null | awk -v name="$1" '
        $1 == name && $2 ~ /^[0-9]+$/ { print $(NF-1); exit }
    '
}

if [ "$REFRESH_HZ" -le 0 ]; then
    PREFLIGHT="$RUN_DIR/preflight.json"
    REFRESH_HZ=60
    run_with_timeout "$TIMEOUT_S" "$RUN_DIR/preflight.stdout.log" "$RUN_DIR/preflight.stderr.log" \
        "$EXE" --perf-baseline --scenario startup --warmup-s 0 --duration-s 0.001 --refresh-hz "$REFRESH_HZ" --out "$PREFLIGHT" || fail "preflight refresh run failed"
    REFRESH_HZ="$(python3 - "$PREFLIGHT" <<'PY'
import json, sys
data = json.load(open(sys.argv[1], encoding="utf-8"))
measured = data.get("measured_refresh_hz")
print(int(round(measured)) if measured and measured > 1 else 60)
PY
)"
fi
REFRESH_SOURCE="engine measured_refresh_hz via preflight startup run; used=$REFRESH_HZ (system_profiler has no refresh field)"

log "run all x${RUNS} (warmup=${WARMUP_S}s duration=${DURATION_S}s refresh=${REFRESH_HZ}Hz gui=${GUI_MODE})"
for index in $(seq 1 "$RUNS"); do
    STDOUT="$RUN_DIR/all-${index}.stdout.log"; STDERR="$RUN_DIR/all-${index}.stderr.log"; JSON="$RUN_DIR/all-${index}.json"
    START_NS="$(date +%s%N)"; RC=0
    if [ "$GUI_MODE" = "open" ]; then
        LAUNCH_METHOD="terminal-open"
        run_gui_open "$JSON" "$STDOUT" "$STDERR" > /dev/null || RC=$?
    else
        LAUNCH_METHOD="direct"
        ATTEMPTS+=("direct run_with_timeout: target/$PROFILE/examples/demo --perf-baseline --scenario all --warmup-s $WARMUP_S --duration-s $DURATION_S")
        run_with_timeout "$TIMEOUT_S" "$STDOUT" "$STDERR" "$EXE" --perf-baseline --scenario all --warmup-s "$WARMUP_S" --duration-s "$DURATION_S" --refresh-hz "$REFRESH_HZ" --out "$JSON" || RC=$?
        if [ "$RC" -ne 0 ] && [ "$GUI_MODE" = "auto" ]; then
            log "direct run failed (rc=$RC); retrying via LaunchServices/Terminal GUI session"
            LAUNCH_METHOD="terminal-open"
            RC=0
            ATTEMPTS+=("direct run failed rc=$RC; fallback: open -a Terminal <repo>/target/perf-baseline/<stamp>-<sha>/gui-run.command")
            run_gui_open "$JSON" "$STDOUT" "$STDERR" > /dev/null || RC=$?
        fi
    fi
    END_NS="$(date +%s%N)"
    [ "$RC" -eq 0 ] || fail "scenario all run ${index} exit=${RC}: $(tail -n 8 "$STDERR" 2>/dev/null)"
    [ -s "$JSON" ] || fail "scenario all run ${index} produced no JSON"
    python3 - "$START_NS" "$END_NS" > "$RUN_DIR/all-${index}.wall.json" <<'PY'
import json, sys
json.dump({"wall_s": round((int(sys.argv[2]) - int(sys.argv[1])) / 1e9, 3)}, sys.stdout)
PY
    log "  run ${index} done (launch=$LAUNCH_METHOD)"
done
GUI_ARTIFACTS=""
if [ -f "$RUN_DIR/gui-run.command" ]; then GUI_ARTIFACTS="$(placeholder "$RUN_DIR")/gui-run.command"; fi

log "idle probe (warmup=${WARMUP_S}s duration=${IDLE_DURATION_S}s)"
IDLE_JSON="$RUN_DIR/idle.json"; IDLE_STDOUT="$RUN_DIR/idle.stdout.log"; IDLE_STDERR="$RUN_DIR/idle.stderr.log"
IDLE_CSV="$RUN_DIR/idle.samples.csv"
printf 't_s,cpu_seconds,rss_kb,wakeups\n' > "$IDLE_CSV"
ATTEMPTS+=("sampled idle probe: target/$PROFILE/examples/demo --perf-baseline --scenario idle --warmup-s $WARMUP_S --duration-s $IDLE_DURATION_S")
START_NS="$(date +%s%N)"
if [ "$GUI_MODE" = "open" ]; then
    GUI_COMMAND="$RUN_DIR/idle-run.command"; IDLE_RC_FILE="$RUN_DIR/idle-run.rc"; rm -f "$IDLE_RC_FILE"
    {
        printf '#!/bin/bash\ncd %q\n' "$ROOT"
        printf '%q --perf-baseline --scenario idle --warmup-s %s --duration-s %s --refresh-hz %s --out %q > %q 2> %q\necho $? > %q\n' "$EXE" "$WARMUP_S" "$IDLE_DURATION_S" "$REFRESH_HZ" "$IDLE_JSON" "$IDLE_STDOUT" "$IDLE_STDERR" "$IDLE_RC_FILE"
    } > "$GUI_COMMAND"; chmod +x "$GUI_COMMAND"; open -a Terminal "$GUI_COMMAND"; IDLE_PID=""
else
    "$EXE" --perf-baseline --scenario idle --warmup-s "$WARMUP_S" --duration-s "$IDLE_DURATION_S" --refresh-hz "$REFRESH_HZ" --out "$IDLE_JSON" >"$IDLE_STDOUT" 2>"$IDLE_STDERR" & IDLE_PID=$!
fi
guard=$(( $(date +%s) + TIMEOUT_S ))
WAKEUPS=(); WAKEUPS_ERROR=""
while :; do
    if [ -n "${IDLE_PID:-}" ]; then
        if ! kill -0 "$IDLE_PID" 2>/dev/null; then break; fi
        SAMPLE_PID="$IDLE_PID"
    else
        SAMPLE_PID="$(pgrep -f "target/$PROFILE/examples/demo --perf-baseline --scenario idle" | head -n 1 || true)"
        if [ -z "$SAMPLE_PID" ] && [ -f "$RUN_DIR/idle-run.rc" ]; then break; fi
    fi
    if [ "$(date +%s)" -gt "$guard" ]; then
        [ -n "${IDLE_PID:-}" ] && kill -9 "$IDLE_PID" 2>/dev/null || true
        fail "idle probe timeout after ${TIMEOUT_S}s"
    fi
    SAMPLE_COUNT=$(( ${SAMPLE_COUNT:-0} + 1 ))
    if [ -n "${SAMPLE_PID:-}" ]; then
        CPU_TEXT="$(ps -p "$SAMPLE_PID" -o cputime= 2>/dev/null || true)"
        RSS_TEXT="$(ps -p "$SAMPLE_PID" -o rss= 2>/dev/null || true)"
        WAKEUP_VALUE=""
        if [ $(( SAMPLE_COUNT % 5 )) -eq 1 ]; then
            if command -v sudo >/dev/null 2>&1 && sudo -n true 2>/dev/null; then
                WAKEUP_VALUE="$(sample_powermetrics demo 2>/dev/null || true)"
                if [ -n "$WAKEUP_VALUE" ]; then WAKEUPS+=("$WAKEUP_VALUE"); fi
            else
                WAKEUPS_ERROR="sudo -n not permitted"
            fi
        fi
        if [ -n "$CPU_TEXT" ]; then
            CPU_SECONDS="$(cputime_to_seconds "$CPU_TEXT")"
            T="$(python3 -c 'import sys; print(round((int(sys.argv[2])-int(sys.argv[1]))/1e9,3))' "$START_NS" "$(date +%s%N)")"
            printf '%s,%s,%s,%s\n' "$T" "$CPU_SECONDS" "${RSS_TEXT:-0}" "${WAKEUP_VALUE:-}" >> "$IDLE_CSV"
        fi
    fi
    sleep 0.2
done
[ -n "${IDLE_PID:-}" ] && { wait "$IDLE_PID" || fail "idle probe exit=$?"; }
if [ -f "$RUN_DIR/idle-run.rc" ] && [ "$(cat "$RUN_DIR/idle-run.rc")" != "0" ]; then
    fail "idle probe exit=$(cat "$RUN_DIR/idle-run.rc")"
fi
END_NS="$(date +%s%N)"
LIFETIME_S="$(python3 -c 'import sys; print(round((int(sys.argv[2])-int(sys.argv[1]))/1e9,3))' "$START_NS" "$END_NS")"
[ -s "$IDLE_JSON" ] || fail "idle probe produced no JSON"
WAKEUPS_COUNT="${#WAKEUPS[@]}"
WAKEUPS_MEAN=""
if [ "$WAKEUPS_COUNT" -gt 0 ]; then
    WAKEUPS_MEAN="$(printf '%s\n' "${WAKEUPS[@]}" | python3 -c 'import sys; values=[float(x) for x in sys.stdin.read().split() if x]; print(round(sum(values)/len(values), 4) if values else "")')"
fi

python3 - "$IDLE_CSV" "$IDLE_JSON" "$IDLE_DURATION_S" "$LIFETIME_S" "$WARMUP_S" "${WAKEUPS_MEAN:-}" "$WAKEUPS_COUNT" "$WAKEUPS_ERROR" "$(placeholder "$IDLE_CSV")" > "$RUN_DIR/idle.probe.json" <<'PY'
import json, sys

csv_path, json_path = sys.argv[1], sys.argv[2]
duration, lifetime, warmup = float(sys.argv[3]), float(sys.argv[4]), float(sys.argv[5])
wakeups_mean = None
wakeups_count = 0
wakeups_error = sys.argv[8]
raw_samples = sys.argv[9]
rows = []
with open(csv_path, encoding="utf-8") as handle:
    next(handle)
    for line in handle:
        parts = line.rstrip("\n").split(",")
        if len(parts) == 4:
            rows.append((float(parts[0]), float(parts[1]), int(parts[2]), parts[3]))
rows = [row for row in rows if row[2] > 0]
window_start = max(0.0, lifetime - duration)
window = [row for row in rows if row[0] >= window_start]
measure_wakeups = [(row[0], float(row[3])) for row in window if row[3].strip()]
steady = measure_wakeups
wakeups_dropped = 0
steady_start = window_start
if warmup > 0.0 and steady:
    steady_start = max(window_start, warmup)
    steady = [item for item in steady if item[0] >= steady_start]
    if steady:
        steady = steady[1:]
        wakeups_dropped = 1
wakeups_values = [value for _, value in steady]
if wakeups_values:
    wakeups_mean = round(sum(wakeups_values) / len(wakeups_values), 4)
    wakeups_count = len(wakeups_values)
probe = {
    "wall_s": lifetime, "duration_s": duration, "warmup_s": None,
    "window_s": round(lifetime - window_start, 3),
    "process_cpu_ns": None, "process_cpu_pct": None, "process_rss_bytes": None,
    "gpu_dedicated_bytes": None,
    "gpu_memory_source": "macos: no unprivileged per-process GPU memory (ioreg exposes whole-machine IOAccelerator memory only); not measured",
    "wakeups_per_s": wakeups_mean,
    "wakeups_samples": wakeups_count,
    "wakeups_samples_total": len(measure_wakeups),
    "wakeups_samples_dropped": wakeups_dropped,
    "wakeups_window_start_s": round(steady_start, 3),
    "wakeups_source": ("macos: sudo -n powermetrics -n 1 -i 500 -s tasks, per-process Wakeups (Intr) for demo averaged ONLY over the steady part of the idle measurement window; samples before warmup end are excluded and the first remaining powermetrics interval (straddles warmup) is dropped, raw samples retained in raw_samples" if wakeups_mean is not None
                       else "macos: per-process wakeups unavailable: " + (wakeups_error or "powermetrics returned no demo sample")),
    "frames_committed": None, "frame_hook_invocations": None, "frame_budget_deferrals": None,
    "ticker_armed": None, "raw_json": json_path, "raw_samples": raw_samples,
}
if len(window) >= 2:
    first, last = window[0], window[-1]
    span = last[0] - first[0]
    if span > 0:
        cpu_delta = last[1] - first[1]
        if cpu_delta >= 0:
            probe["process_cpu_ns"] = int(round(cpu_delta * 1e9))
            probe["process_cpu_pct"] = round(100.0 * cpu_delta / span, 4)
        else:
            probe["wakeups_source"] = probe["wakeups_source"] + " (cpu: ps cputime delta was negative, reported null)"
    probe["process_rss_bytes"] = int(max(row[2] for row in window) * 1024)
with open(json_path, encoding="utf-8") as handle:
    demo = json.load(handle)
idle = demo["scenarios"]["idle"]
probe.update({
    "duration_s": idle["duration_s"], "warmup_s": idle["warmup_s"],
    "frames_committed": idle["frames_committed"],
    "frame_hook_invocations": idle["frame_hook_invocations"],
    "frame_budget_deferrals": idle.get("frame_budget_deferrals"),
    "ticker_armed": idle["ticker_armed"],
})
json.dump(probe, sys.stdout)
PY

HOST_LABEL="$HOST_LABEL"
CPU="$(sysctl -n machdep.cpu.brand_string 2>/dev/null || echo unknown)"
GPU="$(system_profiler SPDisplaysDataType 2>/dev/null | awk -F': ' '/Chipset Model/{print $2; exit}')"
OS_NAME="macOS $(sw_vers -productVersion 2>/dev/null)"
DISPLAY_W=""; DISPLAY_H=""
RESOLUTION="$(system_profiler SPDisplaysDataType 2>/dev/null | awk -F': ' '/Resolution/{print $2; exit}')"
if [ -n "$RESOLUTION" ]; then
    DISPLAY_W="$(printf '%s' "$RESOLUTION" | awk '{print $1}')"
    DISPLAY_H="$(printf '%s' "$RESOLUTION" | awk '{print $3}')"
fi
BACKEND="$(python3 - "$RUN_DIR/all-1.stdout.log" "$RUN_DIR/all-1.stderr.log" <<'PY'
import re, sys
backend = ""
pattern = re.compile(r"kytrix:\s*(d3d12|metal|vulkan)\b", re.IGNORECASE)
for path in sys.argv[1:]:
    if backend:
        break
    try:
        handle = open(path, encoding="utf-8", errors="replace")
    except Exception:
        continue
    for line in handle:
        match = pattern.search(line)
        if match:
            backend = match.group(1).lower()
            break
print(backend or "metal")
PY
)"

log "assemble fragment"
python3 - "$RUN_DIR" "$ROOT" "$PLATFORM" "$PROFILE" "$REPRESENTATIVE" "$GIT_HEAD" "$GIT_BRANCH" "$GIT_DIRTY" "$RUSTC" "$CARGO" "$REFRESH_HZ" "$HOST_LABEL" "$CPU" "$GPU" "$OS_NAME" "$BACKEND" "$RUNS" "$WARMUP_S" "$DURATION_S" "$FRAGMENT_DIR" "$DISPLAY_W" "$DISPLAY_H" "$REFRESH_SOURCE" "$LAUNCH_METHOD" "$GUI_ARTIFACTS" "${ATTEMPTS[@]}" <<'PY'
import json, sys, datetime, os

(run_dir, root, platform, profile, representative, git_head, git_branch, git_dirty,
 rustc, cargo, refresh_hz, host, cpu, gpu, os_name, backend, runs, warmup, duration,
 fragment_dir, display_w, display_h, refresh_source, launch_method, gui_artifacts) = sys.argv[1:26]
attempts = sys.argv[26:]
runs = int(runs)
now = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
run_json = os.path.join(run_dir, "all-1.json")
wall = json.load(open(os.path.join(run_dir, "all-1.wall.json"), encoding="utf-8"))["wall_s"]
demo = json.load(open(run_json, encoding="utf-8"))
idle_probe = json.load(open(os.path.join(run_dir, "idle.probe.json"), encoding="utf-8"))

def placeholder(text):
    return text.replace(root.rstrip("/"), "<repo>")

def p99_of(data, name):
    interval = data["scenarios"][name].get("frame_present_interval_ms")
    return interval["p99"] if interval else None

summaries = []
for index in range(1, runs + 1):
    data = json.load(open(os.path.join(run_dir, f"all-{index}.json"), encoding="utf-8"))
    wall_i = json.load(open(os.path.join(run_dir, f"all-{index}.wall.json"), encoding="utf-8"))["wall_s"]
    summaries.append({
        "index": index, "wall_s": wall_i,
        "startup_first_committed_ms": data["scenarios"]["startup"]["first_committed_frame_ms"],
        "animation_frames": data["scenarios"]["animation"]["frames"],
        "animation_interval_p99_ms": p99_of(data, "animation"),
        "animation_drop_rate": data["scenarios"]["animation"]["drop_rate"],
        "scroll_frames": data["scenarios"]["scroll"]["frames"],
        "scroll_interval_p99_ms": p99_of(data, "scroll"),
        "scroll_drop_rate": data["scenarios"]["scroll"]["drop_rate"],
    })

def delta_pct(first, second):
    if not first or second is None:
        return None
    return round((second - first) / first * 100.0, 4)

stability = None
if runs >= 2:
    first, second = summaries[0], summaries[1]
    stability = {
        "runs": summaries,
        "animation_interval_p99_delta_pct": delta_pct(first["animation_interval_p99_ms"], second["animation_interval_p99_ms"]),
        "scroll_interval_p99_delta_pct": delta_pct(first["scroll_interval_p99_ms"], second["scroll_interval_p99_ms"]),
        "animation_frames_delta_pct": delta_pct(first["animation_frames"], second["animation_frames"]),
        "scroll_frames_delta_pct": delta_pct(first["scroll_frames"], second["scroll_frames"]),
        "notes": "consecutive runs on the same machine; >10% deviation is recorded as environment noise in .docs/exec/tasks/M0-01b.md",
    }

def display_number(value):
    return int(value) if value else None

bundle = {
    "schema_version": 1,
    "platform": platform,
    "status": "ok",
    "captured_at": now,
    "git_head": git_head,
    "git_branch": git_branch,
    "git_dirty": git_dirty == "true",
    "rustc": rustc,
    "cargo": cargo,
    "cargo_profile": profile,
    "representative": representative == "true",
    "representative_reason": "macOS Intel Iris Plus Graphics 655 integrated GPU is below the PLAN section 7 mid-range reference hardware; use only for same-machine relative baselines (open-decisions OD-2)",
    "features": demo.get("features", []),
    "machine": {
        "host": host, "cpu": cpu, "gpu": gpu, "os": os_name, "backend": backend,
        "display": {"width": display_number(display_w), "height": display_number(display_h),
                     "refresh_hz": int(refresh_hz), "source": refresh_source},
    },
    "run": {
        "command": f"target/{profile}/examples/demo --perf-baseline --scenario all --warmup-s {warmup} --duration-s {duration} --refresh-hz {refresh_hz} --out <repo>/target/perf-baseline/<stamp>-<sha>/all-N.json",
        "scenario": "all", "warmup_s": float(warmup), "duration_s": float(duration),
        "wall_s": wall, "raw_json": placeholder(run_json),
        "generated_at": demo["generated_at"],
        "requested_refresh_hz": demo["requested_refresh_hz"],
        "measured_refresh_hz": demo["measured_refresh_hz"],
        "refresh_source": refresh_source,
        "warnings": demo["warnings"], "profile": demo["profile"],
        "features": demo.get("features", []),
        "launch_method": launch_method or "direct",
        "gui_artifacts": gui_artifacts,
        "scenarios": demo["scenarios"], "sources": demo["sources"],
    },
    "stability": stability,
    "idle_probe": idle_probe,
    "memory": {
        "process_rss_bytes": idle_probe["process_rss_bytes"],
        "gpu_dedicated_bytes": None,
        "gpu_memory_source": idle_probe["gpu_memory_source"],
    },
    "sources": {
        "frame_ms": "perf-probe FrameProfile.total_ns / gpu_ns + FramePresentation.presented_at intervals (demo JSON)",
        "draw_calls": "perf-probe FrameProfile.draw_calls",
        "drop_rate": "dropped present intervals / (presented_frames - 1), interval > 1.5x requested refresh period",
        "idle_cpu": "external: ps -o cputime delta over the last duration_s seconds of a dedicated idle run; raw samples in idle_probe.raw_samples",
        "wakeups": idle_probe["wakeups_source"],
        "gpu_memory": "unavailable per-process on macOS; null",
        "startup": "in-process: main entry to first committed frame observation (demo JSON startup section)",
        "display_refresh": "requested refresh = engine measured_refresh_hz rounded via a preflight startup run; system_profiler provides resolution only, backend defaults to metal (engine prints no adapter line)",
    },
    "limitations": [
        "non-reference hardware: macOS MacBook Pro with Intel Iris Plus Graphics 655 integrated GPU (open-decisions OD-2); not the PLAN section 7 reference",
        "perf-probe instrumentation is enabled; absolute numbers are comparable only across runs of the same build/features (OD-1)",
        "per-process GPU memory unavailable; wakeups come from privileged powermetrics (sudo -n) and are null when unavailable",
        "host/paths are sanitized placeholders (macos-dev, <repo>/...) so the committed baseline carries no usernames",
        "launch method is recorded in run.launch_method; terminal-open fallback stores gui-run.command/rc under the run dir",
    ],
}
text = json.dumps(bundle, indent=2).replace(root.rstrip("/"), "<repo>")
with open(os.path.join(run_dir, "fragment.json"), "w", encoding="utf-8") as handle:
    handle.write(text)
with open(os.path.join(fragment_dir, f"{platform}.json"), "w", encoding="utf-8") as handle:
    handle.write(text)
print("PERF_BASELINE_FRAGMENT_BEGIN")
print(json.dumps(json.loads(text), separators=(",", ":")))
print("PERF_BASELINE_FRAGMENT_END")
PY

log "wrote <repo>/target/perf-baseline/${STAMP}-${SHA8}/fragment.json (profile=$PROFILE launch=$LAUNCH_METHOD)"
exit 0

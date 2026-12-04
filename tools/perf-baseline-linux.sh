#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="${PERF_BASELINE_ROOT:-$(cd "$SCRIPT_DIR/.." && pwd)}"
cd "$ROOT"
export PATH="$HOME/.cargo/bin:$PATH"

WARMUP_S="${PERF_BASELINE_WARMUP_S:-2}"
DURATION_S="${PERF_BASELINE_DURATION_S:-10}"
IDLE_DURATION_S="${PERF_BASELINE_IDLE_DURATION_S:-10}"
RUNS="${PERF_BASELINE_RUNS:-1}"
TIMEOUT_S="${PERF_BASELINE_TIMEOUT_S:-1200}"
REFRESH_HZ="${PERF_BASELINE_REFRESH_HZ:-60}"
HOST_LABEL="${PERF_BASELINE_HOST:-linux-dev}"
PLATFORM="linux"
PROFILE="release"
REPRESENTATIVE="false"
GIT_HEAD=""; GIT_BRANCH=""; GIT_DIRTY="false"; RUSTC=""; CARGO=""
RUN_DIR=""; FRAGMENT_DIR="$ROOT/target/perf-baseline/fragments"
ATTEMPTS=()

log() { printf 'perf-baseline-linux: %s\n' "$*"; }

emit_blocked() {
    local reason="$1"
    local out="$FRAGMENT_DIR/$PLATFORM.json"
    mkdir -p "$FRAGMENT_DIR" 2>/dev/null || true
    local sanitized_attempts=()
    for item in "${ATTEMPTS[@]:-}"; do sanitized_attempts+=("${item//$ROOT/<repo>}"); done
    python3 - "$out" "$PLATFORM" "$reason" "$GIT_HEAD" "$GIT_BRANCH" "$GIT_DIRTY" "${sanitized_attempts[@]}" <<'PY' 2>/dev/null || true
import json, sys, datetime
out, platform, reason = sys.argv[1], sys.argv[2], sys.argv[3]
head, branch, dirty = sys.argv[4], sys.argv[5], sys.argv[6]
attempts = sys.argv[7:]
bundle = {
    "schema_version": 1, "platform": platform, "status": "blocked",
    "captured_at": datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ'),
    "git_head": head, "git_branch": branch, "git_dirty": dirty == "true",
    "cargo_profile": "", "representative": False,
    "representative_reason": "blocked capture: Ubuntu VMware VM virtual GPU/2 vCPU is below PLAN section 7 reference hardware (open-decisions OD-3)",
    "reason": reason, "attempts": attempts, "features": [],
    "raw_dir": "target/perf-baseline/",
    "limitations": ["blocked capture: see reason/attempts", "open-decisions OD-3: Ubuntu dev VM has virtual GPU and limited CPU/RAM"],
}
with open(out, "w", encoding="utf-8") as handle:
    json.dump(bundle, handle, indent=2)
print("PERF_BASELINE_FRAGMENT_BEGIN")
print(json.dumps(bundle, separators=(",", ":")))
print("PERF_BASELINE_FRAGMENT_END")
PY
    echo "perf-baseline-linux: BLOCKED $reason" >&2
    exit 1
}

fail() {
    log "FAIL $*"
    emit_blocked "$*"
}

trap 'fail "unexpected failure at line $LINENO"' ERR

for tool in cargo git rustc python3 timeout; do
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
mkdir -p "$RUN_DIR" "$FRAGMENT_DIR" "$ROOT/target/perf-baseline/linux"
echo "$RUN_DIR" > "$ROOT/target/perf-baseline/linux/latest.txt"
LOG="$RUN_DIR/run.log"
exec 3>>"$LOG"
printf 'perf-baseline-linux %s root=%s head=%s dirty=%s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" "$ROOT" "$GIT_HEAD" "$GIT_DIRTY" >&3

log "cargo build (release)"
ATTEMPTS+=("cargo build --release -p ui_core --example demo --features perf-probe")
if ! cargo build --release -p ui_core --example demo --features perf-probe > >(tee -a "$LOG") 2>&1; then
    log "release build failed; falling back to debug (representative=false)"
    PROFILE="debug"
    REPRESENTATIVE="false"
    ATTEMPTS+=("cargo build -p ui_core --example demo --features perf-probe")
    cargo build -p ui_core --example demo --features perf-probe > >(tee -a "$LOG") 2>&1 || fail "debug build failed"
fi
EXE="$ROOT/target/$PROFILE/examples/demo"
[ -x "$EXE" ] || fail "missing example binary: $EXE"

if [ -z "${XDG_RUNTIME_DIR:-}" ] && [ -d "/run/user/$(id -u)" ]; then
    export XDG_RUNTIME_DIR="/run/user/$(id -u)"
fi
if [ -z "${WAYLAND_DISPLAY:-}" ] && [ -n "${XDG_RUNTIME_DIR:-}" ]; then
    if [ -e "$XDG_RUNTIME_DIR/wayland-0" ]; then export WAYLAND_DISPLAY="wayland-0"; fi
fi
if [ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ] && [ -n "${XDG_RUNTIME_DIR:-}" ]; then
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
fi

run_all() {
    local index="$1"
    local stdout="$RUN_DIR/all-${index}.stdout.log"
    local stderr="$RUN_DIR/all-${index}.stderr.log"
    local json="$RUN_DIR/all-${index}.json"
    local start end
    start="$(date +%s%N)"
    ATTEMPTS+=("timeout ${TIMEOUT_S}s $EXE --perf-baseline --scenario all --warmup-s ${WARMUP_S} --duration-s ${DURATION_S} --refresh-hz ${REFRESH_HZ}")
    set +e
    timeout "${TIMEOUT_S}s" "$EXE" --perf-baseline --scenario all --warmup-s "$WARMUP_S" --duration-s "$DURATION_S" --refresh-hz "$REFRESH_HZ" --out "$json" >"$stdout" 2>"$stderr"
    local rc=$?
    set -e
    end="$(date +%s%N)"
    [ "$rc" -eq 0 ] || fail "scenario all run ${index} exit=${rc}: $(tail -n 5 "$stderr")"
    [ -s "$json" ] || fail "scenario all run ${index} produced no JSON"
    python3 - "$start" "$end" > "$RUN_DIR/all-${index}.wall.json" <<'PY'
import json, sys
start, end = int(sys.argv[1]), int(sys.argv[2])
json.dump({"wall_s": round((end - start) / 1e9, 3)}, sys.stdout)
PY
}

log "run all x${RUNS} (warmup=${WARMUP_S}s duration=${DURATION_S}s refresh=${REFRESH_HZ}Hz)"
for index in $(seq 1 "$RUNS"); do
    run_all "$index"
    log "  run ${index} done: $(cat "$RUN_DIR/all-${index}.wall.json")"
done

log "idle probe (warmup=${WARMUP_S}s duration=${IDLE_DURATION_S}s)"
IDLE_JSON="$RUN_DIR/idle.json"
IDLE_STDOUT="$RUN_DIR/idle.stdout.log"
IDLE_STDERR="$RUN_DIR/idle.stderr.log"
IDLE_CSV="$RUN_DIR/idle.samples.csv"
printf 't_s,cpu_seconds,ctxt_switches,rss_kb\n' > "$IDLE_CSV"
ATTEMPTS+=("sampled idle probe: $EXE --perf-baseline --scenario idle --warmup-s ${WARMUP_S} --duration-s ${IDLE_DURATION_S}")
"$EXE" --perf-baseline --scenario idle --warmup-s "$WARMUP_S" --duration-s "$IDLE_DURATION_S" --refresh-hz "$REFRESH_HZ" --out "$IDLE_JSON" >"$IDLE_STDOUT" 2>"$IDLE_STDERR" &
IDLE_PID=$!
CLK_TCK="$(getconf CLK_TCK)"
start_ns="$(date +%s%N)"
guard=$(( $(date +%s) + TIMEOUT_S ))
while kill -0 "$IDLE_PID" 2>/dev/null; do
    if [ "$(date +%s)" -gt "$guard" ]; then
        kill -9 "$IDLE_PID" 2>/dev/null || true
        fail "idle probe timeout"
    fi
    if [ -r "/proc/$IDLE_PID/stat" ]; then
        cpu_ticks="$(python3 - "$IDLE_PID" <<'PY'
import sys
try:
    stat = open(f"/proc/{sys.argv[1]}/stat", encoding="utf-8").read()
    rest = stat[stat.rindex(")") + 2:].split()
    print(int(rest[11]) + int(rest[12]))
except Exception:
    print(0)
PY
)"
        ctxt="$(python3 - "$IDLE_PID" <<'PY'
import sys
vol = non = 0
try:
    for line in open(f"/proc/{sys.argv[1]}/status", encoding="utf-8"):
        if line.startswith("voluntary_ctxt_switches:"):
            vol = int(line.split()[1])
        elif line.startswith("nonvoluntary_ctxt_switches:"):
            non = int(line.split()[1])
except Exception:
    pass
print(vol + non)
PY
)"
        rss="$(python3 - "$IDLE_PID" <<'PY'
import sys
rss = 0
try:
    for line in open(f"/proc/{sys.argv[1]}/status", encoding="utf-8"):
        if line.startswith("VmRSS:"):
            rss = int(line.split()[1])
except Exception:
    pass
print(rss)
PY
)"
        t="$(python3 -c 'import sys; print(round((int(sys.argv[2])-int(sys.argv[1]))/1e9,3))' "$start_ns" "$(date +%s%N)")"
        printf '%s,%s,%s,%s\n' "$t" "$(python3 -c 'import sys; print(round(int(sys.argv[1])/int(sys.argv[2]),6))' "$cpu_ticks" "$CLK_TCK")" "$ctxt" "$rss" >> "$IDLE_CSV"
    fi
    sleep 0.2
done
wait "$IDLE_PID" || fail "idle probe exit=$?"
end_ns="$(date +%s%N)"
LIFETIME_S="$(python3 -c 'import sys; print(round((int(sys.argv[2])-int(sys.argv[1]))/1e9,3))' "$start_ns" "$end_ns")"
[ -s "$IDLE_JSON" ] || fail "idle probe produced no JSON"

python3 - "$IDLE_CSV" "$IDLE_JSON" "$IDLE_DURATION_S" "$LIFETIME_S" > "$RUN_DIR/idle.probe.json" <<'PY'
import json, sys

csv_path, json_path, duration, lifetime = sys.argv[1], sys.argv[2], float(sys.argv[3]), float(sys.argv[4])
rows = []
with open(csv_path, encoding="utf-8") as handle:
    next(handle)
    for line in handle:
        parts = line.strip().split(",")
        if len(parts) == 4:
            rows.append((float(parts[0]), float(parts[1]), int(parts[2]), int(parts[3])))
window_start = max(0.0, lifetime - duration)
window = [row for row in rows if row[0] >= window_start]
probe = {
    "wall_s": lifetime,
    "duration_s": duration,
    "warmup_s": None,
    "window_s": round(lifetime - window_start, 3),
    "process_cpu_ns": None,
    "process_cpu_pct": None,
    "process_rss_bytes": None,
    "gpu_dedicated_bytes": None,
    "gpu_memory_source": "linux: unprivileged per-process GPU memory unavailable (VMware virtual GPU, no perf counters); not measured",
    "wakeups_per_s": None,
    "wakeups_source": "linux: /proc/<pid>/status voluntary+nonvoluntary_ctxt_switches delta / idle window (process context-switch proxy; not an OS wakeup count)",
    "frames_committed": None,
    "frame_hook_invocations": None,
    "frame_budget_deferrals": None,
    "ticker_armed": None,
    "raw_json": json_path.replace("\\", "/"),
}
if len(window) >= 2:
    first, last = window[0], window[-1]
    span = last[0] - first[0]
    if span > 0:
        cpu_delta = last[1] - first[1]
        probe["process_cpu_ns"] = int(round(cpu_delta * 1e9))
        probe["process_cpu_pct"] = round(100.0 * cpu_delta / span, 4)
        probe["wakeups_per_s"] = round((last[2] - first[2]) / span, 3)
    probe["process_rss_bytes"] = int(max(row[3] for row in window) * 1024)
with open(json_path, encoding="utf-8") as handle:
    demo = json.load(handle)
idle = demo["scenarios"]["idle"]
probe.update({
    "duration_s": idle["duration_s"],
    "warmup_s": idle["warmup_s"],
    "frames_committed": idle["frames_committed"],
    "frame_hook_invocations": idle["frame_hook_invocations"],
    "frame_budget_deferrals": idle.get("frame_budget_deferrals"),
    "ticker_armed": idle["ticker_armed"],
})
json.dump(probe, sys.stdout)
PY

HOST="$HOST_LABEL"
REFRESH_SOURCE="linux (Ubuntu Wayland VM): requested refresh passed on the CLI; engine measured value in run.measured_refresh_hz; display resolution not queried on the VM"
CPU="$(lscpu 2>/dev/null | awk -F': +' '/Model name/{print $2; exit}')"
GPU="$( (lspci 2>/dev/null || true) | awk -F': ' '/VGA|3D controller|Display controller/{print $2; exit}')"
OS_NAME="$(. /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-Linux}")"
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
print(backend)
PY
)"

log "assemble fragment"
python3 - "$RUN_DIR" "$ROOT" "$PLATFORM" "$PROFILE" "$REPRESENTATIVE" "$GIT_HEAD" "$GIT_BRANCH" "$GIT_DIRTY" "$RUSTC" "$CARGO" "$REFRESH_HZ" "$HOST" "$CPU" "$GPU" "$OS_NAME" "$BACKEND" "$RUNS" "$IDLE_DURATION_S" "$WARMUP_S" "$DURATION_S" "$FRAGMENT_DIR" "$REFRESH_SOURCE" "${ATTEMPTS[@]}" <<'PY'
import json, sys, datetime, os, glob

(run_dir, root, platform, profile, representative, git_head, git_branch, git_dirty,
 rustc, cargo, refresh_hz, host, cpu, gpu, os_name, backend, runs, idle_duration,
 warmup, duration, fragment_dir, refresh_source) = sys.argv[1:23]
attempts = [item.replace(root.rstrip("/"), "<repo>") for item in sys.argv[23:]]
runs = int(runs)
now = datetime.datetime.now(datetime.timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
run_json = os.path.join(run_dir, "all-1.json")
wall = json.load(open(os.path.join(run_dir, "all-1.wall.json"), encoding="utf-8"))["wall_s"]
demo = json.load(open(run_json, encoding="utf-8"))
idle_probe = json.load(open(os.path.join(run_dir, "idle.probe.json"), encoding="utf-8"))
def p99_of(data, name):
    interval = data["scenarios"][name].get("frame_present_interval_ms")
    return interval["p99"] if interval else None

summaries = []
for index in range(1, runs + 1):
    data = json.load(open(os.path.join(run_dir, f"all-{index}.json"), encoding="utf-8"))
    wall_i = json.load(open(os.path.join(run_dir, f"all-{index}.wall.json"), encoding="utf-8"))["wall_s"]
    summaries.append({
        "index": index,
        "wall_s": wall_i,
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

animation_frames = demo["scenarios"]["animation"]["frames"]
scroll_frames = demo["scenarios"]["scroll"]["frames"]
observed = demo["scenarios"]["startup"]["observed_frames"]
partial_scenarios = json.loads(json.dumps(demo["scenarios"]))
for scenario_name in ("animation", "scroll", "text"):
    if partial_scenarios[scenario_name]["frames"] == 0:
        partial_scenarios[scenario_name]["drop_rate"] = None
        partial_scenarios[scenario_name]["dropped_frames"] = None
if animation_frames == 0 or scroll_frames == 0:
    blocked = {
        "schema_version": 1, "platform": platform, "status": "blocked",
        "captured_at": now, "git_head": git_head, "git_branch": git_branch,
        "git_dirty": git_dirty == "true", "rustc": rustc, "cargo": cargo,
        "cargo_profile": profile, "representative": False,
        "reason": "Wayland VM session rendered 0 frames for continuous scenarios (animation="
                  + str(animation_frames) + ", scroll=" + str(scroll_frames)
                  + ", startup observed=" + str(observed)
                  + "); the compositor/session never delivered presentable frames after startup, so load-scenario metrics are unavailable",
        "attempts": attempts,
        "machine": {"host": host},
        "features": demo.get("features", []),
        "raw_dir": "<repo>/target/perf-baseline/",
        "representative_reason": "blocked capture: Ubuntu VMware VM virtual GPU/2 vCPU is below PLAN section 7 reference hardware (open-decisions OD-3)",
        "partial": {"scenarios": partial_scenarios, "idle_probe": idle_probe},
        "limitations": [
            "blocked capture: Wayland VMware VM session did not render continuous frames (0 animation/scroll frames)",
            "open-decisions OD-3: Ubuntu dev VM has virtual GPU (llvmpipe CPU renderer) and limited CPU/RAM",
            "idle probe still measured external CPU/context switches for audit only",
        ],
    }
    text = json.dumps(blocked, indent=2).replace(root.rstrip("/"), "<repo>")
    with open(os.path.join(run_dir, "fragment.json"), "w", encoding="utf-8") as handle:
        handle.write(text)
    with open(os.path.join(fragment_dir, f"{platform}.json"), "w", encoding="utf-8") as handle:
        handle.write(text)
    print("PERF_BASELINE_FRAGMENT_BEGIN")
    print(json.dumps(json.loads(text), separators=(",", ":")))
    print("PERF_BASELINE_FRAGMENT_END")
    raise SystemExit(0)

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
    "features": demo.get("features", []),
    "representative": representative == "true",
    "representative_reason": "Ubuntu VMware VM with virtual GPU (llvmpipe), 2 vCPU and 5.3GB RAM: below PLAN section 7 reference hardware; same-VM relative comparisons only (open-decisions OD-3)",
    "machine": {
        "host": host, "cpu": cpu, "gpu": gpu, "os": os_name, "backend": backend,
        "display": {"width": None, "height": None, "refresh_hz": int(refresh_hz), "source": refresh_source},
    },
    "run": {
        "command": f"target/{profile}/examples/demo --perf-baseline --scenario all --warmup-s {warmup} --duration-s {duration} --refresh-hz {refresh_hz} --out <run-dir>/all-N.json",
        "scenario": "all",
        "warmup_s": float(warmup),
        "duration_s": float(duration),
        "wall_s": wall,
        "raw_json": run_json.replace(root.rstrip("/") + "/", ""),
        "generated_at": demo["generated_at"],
        "requested_refresh_hz": demo["requested_refresh_hz"],
        "measured_refresh_hz": demo["measured_refresh_hz"],
        "warnings": demo["warnings"],
        "profile": demo["profile"],
        "refresh_source": refresh_source,
        "scenarios": demo["scenarios"],
        "sources": demo["sources"],
    },
    "stability": stability,
    "idle_probe": idle_probe,
    "memory": {
        "process_rss_bytes": idle_probe["process_rss_bytes"],
        "gpu_dedicated_bytes": idle_probe["gpu_dedicated_bytes"],
        "gpu_memory_source": idle_probe["gpu_memory_source"],
    },
    "sources": {
        "frame_ms": "perf-probe FrameProfile.total_ns / gpu_ns + FramePresentation.presented_at intervals (demo JSON)",
        "draw_calls": "perf-probe FrameProfile.draw_calls",
        "drop_rate": "dropped present intervals / (presented_frames - 1), interval > 1.5x requested refresh period",
        "idle_cpu": "external: /proc/<pid>/stat utime+stime delta over the last duration_s seconds of a dedicated idle run",
        "wakeups": "linux: /proc/<pid>/status context-switch delta per idle second (proxy, not OS wakeups)",
        "gpu_memory": "unavailable on the Ubuntu VMware VM; null",
        "startup": "in-process: main entry to first committed frame observation (demo JSON startup section)",
        "display_refresh": "linux: requested refresh passed on the CLI; engine-measured value in run.measured_refresh_hz; display resolution not queried on the VM",
    },
    "limitations": [
        "non-reference hardware: Ubuntu VMware VM with virtual GPU (lavapipe/virtio), 2 vCPU and 5.3GB RAM (open-decisions OD-2/OD-3); only relative regressions on the same VM are meaningful",
        "host/paths are sanitized placeholders (linux-dev, <repo>/...) so the committed baseline carries no usernames",
        "perf-probe instrumentation is enabled; absolute numbers are only comparable across runs of the same build/features (OD-1)",
        "per-process wakeups are approximated with /proc context-switch deltas, not OS wakeup counters",
        "gpu memory and display resolution are unavailable on this VM and are recorded as null",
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

if python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["status"])' "$FRAGMENT_DIR/$PLATFORM.json" | grep -q blocked; then
    log "blocked: $FRAGMENT_DIR/$PLATFORM.json (see reason)"
    trap - ERR
    exit 3
fi
log "wrote $RUN_DIR/fragment.json (profile=$PROFILE representative=$REPRESENTATIVE)"
exit 0

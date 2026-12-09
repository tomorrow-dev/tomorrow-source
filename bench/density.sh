#!/usr/bin/env bash
# Density (backlog 1e): N agents work at the same time, each in a ws.sh workspace with layered build
# artifacts, in a loop of "edit a file, cargo check" for DURATION seconds. Compares no per-agent limit
# with a per-agent cgroup (1 core, 1 GiB). The whole run is capped at CAP of the machine so it never
# starves other work, and runs at the lowest priority.
# Usage: bench/density.sh [N...]   (default: 2 4 8). Results: $OUT (JSON lines).
set -euo pipefail
D=$(cd "$(dirname "$0")" && pwd)
if [ $# -gt 0 ]; then NS=("$@"); else NS=(2 4 8); fi
DURATION=${DURATION:-90}; CRATE=${CRATE:-tmrw-core}; CAP=${CAP:-800%}
SRC=${SRC:-/tmp/tsrc-src.git}; T=/tmp/tsrc-density; OUT=${OUT:-/tmp/tsrc-density.jsonl}
export RUSTC_WRAPPER="" CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=/tmp/tsrc-work/target

if [ -z "${TSRC_DENSITY_INNER:-}" ]; then
  # Re-run the whole script inside one capped scope.
  exec systemd-run --user --scope -q -p CPUQuota="$CAP" -p MemoryMax=12G \
    env TSRC_DENSITY_INNER=1 nice -n19 ionice -c3 "$0" "${NS[@]}"
fi

unshare -r rm -rf "$T"; mkdir -p "$T"
git clone -q --bare "$SRC" "$T/repo.git"; SHA=$(git -C "$T/repo.git" rev-parse HEAD)
mkdir "$T/snap"; git -C "$T/repo.git" archive "$SHA" | tar -x -C "$T/snap"
"$D/ws.sh" create "$T/repo.git" "$SHA" "$T/snap" "$T/seed" >/dev/null
"$D/ws.sh" run "$T/seed" cargo check -q -p "$CRATE"
mv "$T/seed/u/target" "$T/warm"
mapfile -t files < <(cd "$T/snap/crates/$CRATE/src" && find . -maxdepth 1 -name '*.rs' -printf '%f\n' | sort)

agent() { # id, mode, log
  local id=$1 log=$3 ws="$T/run/a$1" end=$(( $(date +%s) + DURATION )) i=0
  "$D/ws.sh" create "$T/repo.git" "$SHA" "$T/snap" "$ws" >/dev/null
  while [ "$(date +%s)" -lt "$end" ]; do
    local f=${files[$(( (id + i) % ${#files[@]} ))]} t0; t0=$(date +%s.%N)
    TSRC_LAYERS="target=$T/warm" "$D/ws.sh" run "$ws" \
      sh -c "echo '// agent $id step $i' >> crates/$CRATE/src/$f && cargo check -q -j1 -p $CRATE" >/dev/null 2>&1 \
      && echo "$(echo "$(date +%s.%N) - $t0" | bc)" >> "$log"
    i=$((i + 1))
  done
  local cg; cg=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)
  cat "$cg/memory.peak" > "$log.mem" 2>/dev/null || echo 0 > "$log.mem"
}

for N in "${NS[@]}"; do
  for mode in none cgroup; do
    unshare -r rm -rf "$T/run"; mkdir -p "$T/run"
    for id in $(seq 1 "$N"); do
      log="$T/run/lat$id"; : > "$log"
      if [ "$mode" = cgroup ]; then
        systemd-run --user --scope -q -p CPUQuota=100% -p MemoryMax=1G \
          env TSRC_DENSITY_INNER=1 bash -c "$(declare -f agent); $(declare -p D T SHA CRATE DURATION files); agent $id $mode $log" &
      else
        agent "$id" "$mode" "$log" &
      fi
    done
    wait
    python3 - "$T/run" "$N" "$mode" "$DURATION" <<'PY' | tee -a "$OUT"
import json, pathlib, statistics, sys
run, n, mode, dur = pathlib.Path(sys.argv[1]), int(sys.argv[2]), sys.argv[3], int(sys.argv[4])
per = [[float(x) for x in (run / f"lat{i}").read_text().split()] for i in range(1, n + 1)]
lat = sorted(x for p in per for x in p)
mem = [int((run / f"lat{i}.mem").read_text() or 0) // 2**20 for i in range(1, n + 1)]
q = lambda p: round(lat[min(len(lat) - 1, int(p * len(lat)))], 1) if lat else None
print(json.dumps({"agents": n, "limits": mode, "checks": len(lat),
                  "checks_per_min": round(len(lat) / dur * 60, 1),
                  "p50_s": q(0.5), "p95_s": q(0.95),
                  "per_agent_min": min(map(len, per)), "per_agent_max": max(map(len, per)),
                  "peak_mem_mb_max": max(mem) if mode == "cgroup" else None}))
PY
  done
done
unshare -r rm -rf "$T"

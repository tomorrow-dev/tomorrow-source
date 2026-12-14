#!/usr/bin/env bash
# Warm build layers beyond Rust, with the tsrc binary: for each project, one agent cycle (prepare, change one
# source file, verify) in a workspace without a warm layer, then in one over a layer from `tsrc ws warm`.
# Measures the agent's wall time and what the agent writes to disk.
# Usage: bench/warm-layers.sh [name...]   Lowest priority. Results: $OUT (jsonl). Needs TSRC (the tsrc binary).
set -uo pipefail
W=${W:-/tmp/tsrc-wl}; OUT=${OUT:-/tmp/tsrc-wl.jsonl}; TSRC=${TSRC:-/tmp/tsrc-target/release/tsrc}

# name|url|layer dir|prepare (also the warm command)|file the agent changes|verify
PROJECTS=(
  "ts-npm|https://github.com/sindresorhus/ky|node_modules|npm install --no-audit --no-fund --loglevel=error|source/index.ts|npx tsc --noEmit"
  "ts-pnpm|https://github.com/antfu/ni|node_modules|pnpm install --frozen-lockfile --reporter=silent|src/index.ts|pnpm run build >/dev/null"
  "c-cmake|https://github.com/DaveGamble/cJSON|build|cmake -S . -B build -G Ninja -DENABLE_CJSON_TEST=On >/dev/null && cmake --build build -j2 >/dev/null|cJSON.c|cmake --build build -j2 >/dev/null && ctest --test-dir build -Q"
  "cpp-cmake|https://github.com/fmtlib/fmt|build|cmake -S . -B build -G Ninja -DFMT_TEST=ON >/dev/null && cmake --build build -j2 >/dev/null|src/format.cc|cmake --build build -j2 >/dev/null && ctest --test-dir build -Q"
)

mb() { du -sm "$@" 2>/dev/null | awk '{s += $1} END {print s + 0}'; }
secs() { local t0; t0=$(date +%s.%N); "$@" >/dev/null 2>&1; local rc=$?; echo "$(echo "$(date +%s.%N) - $t0" | bc) $rc"; }

for p in "${PROJECTS[@]}"; do
  IFS='|' read -r name url dir prepare file verify <<<"$p"
  [ $# -gt 0 ] && [[ " $* " != *" $name "* ]] && continue
  d=$W/$name
  [ -d "$d" ] && unshare -r rm -rf "$d"
  mkdir -p "$d"
  git clone -q --depth 1 "$url" "$d/src" || continue
  printf '[[build.layer]]\ndir = "%s"\nwarm = "%s"\n' "$dir" "${prepare//\"/\\\"}" > "$d/src/tsrc.toml"
  git -C "$d/src" add tsrc.toml && git -C "$d/src" -c user.name=b -c user.email=b@b commit -qm tsrc
  repo=$d/src/.git
  cycle="$prepare && echo '// agent change' >> $file && $verify"
  [[ $file == *.ts ]] || cycle="$prepare && echo '/* agent change */' >> $file && $verify"

  "$TSRC" ws create "$d/cold" HEAD --repo "$repo" --snapshot "$d/snap" >/dev/null
  read -r cold_s cold_rc < <(secs "$TSRC" ws run "$d/cold" sh -c "$cycle")
  read -r warm_s warm_rc < <(secs "$TSRC" ws warm HEAD --repo "$repo" --snapshot "$d/snap" --cache "$d/cache")
  layers=$("$TSRC" ws warm HEAD --repo "$repo" --snapshot "$d/snap" --cache "$d/cache")
  "$TSRC" ws create "$d/agent" HEAD --repo "$repo" --snapshot "$d/snap" >/dev/null
  read -r agent_s agent_rc < <(secs "$TSRC" ws run "$d/agent" --layer "$layers" sh -c "$cycle")
  # The prepare step alone over the warm layer: what an agent pays before its first change.
  "$TSRC" ws create "$d/inst" HEAD --repo "$repo" --snapshot "$d/snap" >/dev/null
  read -r inst_s inst_rc < <(secs "$TSRC" ws run "$d/inst" --layer "$layers" sh -c "$prepare")
  printf '{"project":"%s","prepare_s":%.2f,"prepare_rc":%s,"prepare_mb":%s,"cold_s":%.1f,"cold_rc":%s,"cold_mb":%s,"warm_once_s":%.1f,"warm_rc":%s,"warm_mb":%s,"agent_s":%.1f,"agent_rc":%s,"agent_mb":%s}\n' \
    "$name" "$inst_s" "$inst_rc" "$(mb "$d/inst/u" "$d/inst/layers")" "$cold_s" "$cold_rc" "$(mb "$d/cold/u" "$d/cold/layers")" "$warm_s" "$warm_rc" "$(mb "$d/cache")" \
    "$agent_s" "$agent_rc" "$(mb "$d/agent/u" "$d/agent/layers")" | tee -a "$OUT"
done

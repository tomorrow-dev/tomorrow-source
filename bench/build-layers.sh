#!/usr/bin/env bash
# Artefacts en couches : une graine compile une fois au chemin fixe, sa sortie devient une base
# chaude en lecture seule ; N agents modifient chacun un fichier différent et recompilent avec
# leur propre couche sur target/. Priorité minimale.
# Usage : bench/build-layers.sh [N] [crate]
set -euo pipefail
N=${1:-3}; CRATE=${2:-tmrw-core}; JOBS=${JOBS:-2}; D=$(cd "$(dirname "$0")" && pwd)
T=/tmp/tsrc-layers; SRC=${SRC:-/tmp/tsrc-src.git}; OUT=${OUT:-/tmp/tsrc-layers.jsonl}
unshare -r rm -rf "$T"; mkdir -p "$T"
git clone -q --bare "$SRC" "$T/repo.git"; SHA=$(git -C "$T/repo.git" rev-parse HEAD)
mkdir "$T/snap"; git -C "$T/repo.git" archive "$SHA" | tar -x -C "$T/snap"
export RUSTC_WRAPPER="" CARGO_INCREMENTAL=0 CARGO_TARGET_DIR=/tmp/tsrc-work/target
nr() { nice -n19 ionice -c3 "$@"; }

# Graine
"$D/ws.sh" create "$T/repo.git" "$SHA" "$T/snap" "$T/seed"
t0=$(date +%s.%N)
nr "$D/ws.sh" run "$T/seed" cargo check -q -j"$JOBS" -p "$CRATE"
seed_s=$(echo "$(date +%s.%N) - $t0" | bc)
mv "$T/seed/u/target" "$T/warm"
echo "{\"step\":\"seed\",\"wall_s\":$seed_s,\"warm_mb\":$(du -sm "$T/warm" | cut -f1)}" | tee -a "$OUT"

# N agents en parallèle, chacun avec sa couche sur target/
mapfile -t files < <(cd "$T/snap/crates/$CRATE/src" && find . -maxdepth 1 -name "*.rs" -printf "%f\n" | sort | head -"$N")
t0=$(date +%s.%N)
for i in $(seq 1 "$N"); do
  "$D/ws.sh" create "$T/repo.git" "$SHA" "$T/snap" "$T/a$i"
  f=${files[$((i-1))]}
  ( TSRC_LAYERS="target=$T/warm" /usr/bin/time -f "%e %U %S" -o "$T/time$i" nice -n19 ionice -c3 "$D/ws.sh" run "$T/a$i" \
      sh -c "echo '// agent $i' >> crates/$CRATE/src/$f && cargo check -q -j$JOBS -p $CRATE" ) &
done
wait
wall=$(echo "$(date +%s.%N) - $t0" | bc)
cpu=$(cat "$T"/time* | awk '{s+=$2+$3} END {printf "%.0f", s}')
layer=$(du -smc "$T"/a*/layers/target/u | tail -1 | cut -f1)
echo "{\"step\":\"agents\",\"agents\":$N,\"wall_s\":$wall,\"cpu_s\":$cpu,\"target_layers_mb_total\":$layer}" | tee -a "$OUT"
unshare -r rm -rf "$T"

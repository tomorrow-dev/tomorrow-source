#!/usr/bin/env bash
# Bench 1c — N agents qui compilent en même temps, chacun dans son espace overlayfs.
# Modes :
#   separate  un dossier target par agent, sans cache (chacun recompile tout)
#   sccache   un dossier target par agent + sccache partagé
#   shared    un seul dossier target pour tous (le verrou de cargo sérialise)
# Usage : bench/build-cache.sh [N] [crate]   (défaut : 4 tmrw-core). Priorité minimale.
set -euo pipefail
N=${1:-4}; CRATE=${2:-tmrw-core}; JOBS=${JOBS:-2}
SRC=${SRC:-/tmp/tsrc-src.git}; W=/tmp/tsrc-build; OUT=${OUT:-/tmp/tsrc-build.jsonl}

unshare -r rm -rf "$W"; mkdir -p "$W/base"
git -C "$SRC" archive HEAD | tar -x -C "$W/base"

# Vague 1 : tout est froid. Vague 2 : de nouveaux agents (dossiers target neufs pour separate et
# sccache), alors que le cache sccache et le dossier target partagé sont chauds.
run_mode() {
  local mode=$1 wave=$2; local root="$W/$mode"; mkdir -p "$root"
  if [ "$wave" = 2 ]; then
    unshare -r rm -rf "$root"/ws* "$root"/time*
    [ "$mode" != shared ] && rm -rf "$root"/target*
  fi
  export SCCACHE_DIR="$root/sccache-cache" SCCACHE_SERVER_PORT=4299
  [ "$mode" = sccache ] && [ "$wave" = 1 ] && { sccache --stop-server >/dev/null 2>&1 || true; SCCACHE_DIR="$root/sccache-cache" sccache --start-server >/dev/null; }
  local t0; t0=$(date +%s.%N)
  for i in $(seq 1 "$N"); do
    local ws="$root/ws$i"; mkdir -p "$ws"/{u,w,m}
    local target="$root/target$i"; [ "$mode" = shared ] && target="$root/target"
    # ~/.cargo/config.toml impose sccache : RUSTC_WRAPPER vide le désactive.
    local wrap="RUSTC_WRAPPER="; [ "$mode" = sccache ] && wrap="RUSTC_WRAPPER=sccache"
    ( /usr/bin/time -f "%e %U %S %M" -o "$root/time$i" nice -n19 ionice -c3 unshare -rm sh -c "
        mount -t overlay o -o lowerdir=$W/base,upperdir=$ws/u,workdir=$ws/w,userxattr,volatile $ws/m &&
        cd $ws/m && env CARGO_TARGET_DIR=$target CARGO_INCREMENTAL=0 $wrap cargo check -q -j$JOBS -p $CRATE
      " >/dev/null 2>&1 ) &
  done
  wait
  local t1; t1=$(date +%s.%N)
  local cpu; cpu=$(cat "$root"/time* | awk '{s+=$2+$3} END {printf "%.0f", s}')
  local rss; rss=$(cat "$root"/time* | awk '{if ($4>m) m=$4} END {printf "%.0f", m/1024}')
  local disk; disk=$(du -sm "$root" --exclude='ws*' | cut -f1)
  printf '{"wave":%d,"mode":"%s","agents":%d,"crate":"%s","wall_s":%.1f,"cpu_s":%s,"max_rss_mb":%s,"disk_mb":%s}\n' \
    "$wave" "$mode" "$N" "$CRATE" "$(echo "$t1 - $t0" | bc)" "$cpu" "$rss" "$disk" | tee -a "$OUT"
  [ "$mode" = sccache ] && [ "$wave" = 2 ] && sccache --stop-server >/dev/null 2>&1 || true
}

for mode in separate sccache shared; do run_mode "$mode" 1; run_mode "$mode" 2; done
unshare -r rm -rf "$W"

#!/usr/bin/env bash
# Benchmark à petite échelle : N espaces de travail via worktrees Git ou via tsrc-fs (FUSE).
# Usage : bench/run.sh <dépôt-source> [N...]   (défaut : 1 5 10)
set -euo pipefail
SRC=$(realpath "$1"); shift
if [ $# -gt 0 ]; then NS=("$@"); else NS=(1 5 10); fi
FS=${TSRC_FS:-/tmp/tsrc-target/release/tsrc-fs}
W=/tmp/tsrc-bench
CRATE=${CRATE:-tmrw-core}
JOBS=${JOBS:-4}
export CARGO_TARGET_DIR=$W/target CARGO_INCREMENTAL=0

now() { date +%s.%N; }
ms() { echo "($2 - $1) * 1000" | bc -l | xargs printf '%.0f'; }

cleanup() {
  for m in "$W"/fuse/*/; do mountpoint -q "$m" 2>/dev/null && fusermount3 -u "$m"; done
  true
}
trap cleanup EXIT
cleanup
rm -rf "$W/repo" "$W/wt" "$W/fuse" "$W/upper" "$W/base"
mkdir -p "$W"/{wt,fuse,upper,base}

git clone -q --local "$SRC" "$W/repo"
git -C "$W/repo" archive HEAD | tar -x -C "$W/base"

printf '%-6s %-4s %12s %12s %10s %10s\n' mode N 'créa_ms/ws' 'disque/ws' 'scan1_ms' 'scan2_ms'
# Lecture complète des N espaces en parallèle (un agent par espace).
scan() { local s0 s1; s0=$(now); for d in "$@"; do (find "$d" -path '*/.git' -prune -o -type f -print0 | xargs -0 cat >/dev/null) & done; wait; s1=$(now); ms $s0 $s1; }
for N in "${NS[@]}"; do
  # Worktrees Git
  t0=$(now)
  for i in $(seq 1 "$N"); do git -C "$W/repo" worktree add -q --detach "$W/wt/$N-$i"; done
  t1=$(now)
  disk=$(du -sk --exclude=.git "$W/wt/$N-1" | cut -f1)
  a=$(scan "$W"/wt/$N-*); b=$(scan "$W"/wt/$N-*)
  printf '%-6s %-4s %12s %10sK %10s %10s\n' git "$N" $(( $(ms $t0 $t1) / N )) "$disk" "$a" "$b"

  # tsrc-fs
  t0=$(now)
  for i in $(seq 1 "$N"); do
    mkdir -p "$W/upper/$N-$i" "$W/fuse/$N-$i"
    "$FS" "$W/base" "$W/upper/$N-$i" "$W/fuse/$N-$i" & 
  done
  for i in $(seq 1 "$N"); do until mountpoint -q "$W/fuse/$N-$i"; do sleep 0.005; done; done
  t1=$(now)
  disk=$(du -sk "$W/upper/$N-1" | cut -f1)
  a=$(scan "$W"/fuse/$N-*); b=$(scan "$W"/fuse/$N-*)
  printf '%-6s %-4s %12s %10sK %10s %10s\n' tsrc "$N" $(( $(ms $t0 $t1) / N )) "$disk" "$a" "$b"
done

# Build : dépendances compilées une fois (cible partagée), puis cargo check du crate dans chaque mode.
echo; echo "cargo check -p $CRATE (deps en cache partagé, -j$JOBS)"
(cd "$W/base" && nice cargo check -q -j"$JOBS" -p "$CRATE" 2>/dev/null)
declare -A tot=([wt]=0 [fuse]=0)
for r in $(seq 1 "${RUNS:-5}"); do
  order="wt fuse"; (( r % 2 == 0 )) && order="fuse wt"
  for mode in $order; do
    d="$W/$mode/1-1"
    touch "$d/crates/$CRATE/src/lib.rs"
    t0=$(now); (cd "$d" && nice cargo check -q -j"$JOBS" -p "$CRATE" 2>/dev/null); t1=$(now)
    m=$(ms $t0 $t1); tot[$mode]=$(( tot[$mode] + m )); echo "run $r $mode: $m ms"
  done
done
echo "moyenne wt: $(( tot[wt] / ${RUNS:-5} )) ms, fuse: $(( tot[fuse] / ${RUNS:-5} )) ms"

# Le changeset de l'agent = sa couche d'écriture.
echo '// agent edit' >> "$W/fuse/1-1/crates/$CRATE/src/lib.rs"
echo; echo "changeset de l'agent fuse/1-1 :"; (cd "$W/upper/1-1" && find . -type f | grep -v '^./target' | head)

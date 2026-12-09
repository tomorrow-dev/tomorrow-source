#!/usr/bin/env bash
# Item 1d : base qui vieillit, avec et sans mise à jour automatique. 3 répétitions par mode.
OUT=${OUT:-/tmp/tsrc-refresh.jsonl}; SRC=${SRC:-/tmp/tsrc-src.git}
for _ in 1 2 3; do for mode in "" --refresh; do
  timeout 900 nice -n19 ionice -c3 python3 -I "$(dirname "$0")/sim.py" "$SRC" --backend overlay --agents 8 \
    --tasks 16 --batch 0 --think 10 --verify sleep:5 $mode --root /tmp/tsrc-sim --out "$OUT" >/dev/null 2>&1
done; done
echo fini

#!/usr/bin/env bash
# Experiment matrix, at minimum priority so that the rest of the machine is not disturbed.
OUT=${OUT:-/tmp/tsrc-matrix.jsonl}; SRC=${SRC:-/tmp/tsrc-src.git}
for n in 4 8; do for batch in 1 4; do for b in git tsrc overlay; do
  timeout 900 nice -n19 ionice -c3 python3 -I "$(dirname "$0")/sim.py" "$SRC" --backend $b --agents $n \
    --tasks 16 --batch $batch --think 10 --verify sleep:5 --root /tmp/tsrc-sim --out "$OUT" >/dev/null 2>&1
done; done; done
echo "done"

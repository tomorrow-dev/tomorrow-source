#!/usr/bin/env bash
# Real verification (cargo check): fixed batches of 1 and 4 against adaptive batches, 8 agents, overlayfs.
OUT=${OUT:-/tmp/tsrc-matrix-verify.jsonl}; SRC=${SRC:-/tmp/tsrc-src.git}
for batch in 1 4 0; do
  timeout 3600 nice -n19 ionice -c3 python3 -I "$(dirname "$0")/sim.py" "$SRC" --backend overlay \
    --agents 8 --tasks 16 --batch $batch --think 10 --verify check --jobs 2 --warm \
    --root /tmp/tsrc-sim --out "$OUT"
done
echo "done"

# Bench 0003 — merge queue with real verification

Date: 2026-12-09. `bench/matrix-verify.sh`, raw results in `bench/results/0003.jsonl`.

Conditions:
- 8 simulated agents in overlayfs workspaces;
- 16 real tomorrow-code commits, 10 s of "thinking" per task;
- verification: a real `cargo check -p <touched crates>` on 2 cores, at minimum priority, without
  sccache, shared and prewarmed target directory.

| Batches | Total time | Merged | Merges/min | Verification failures | Bisections | Mean verification time |
|------|--------------|----------|------------|-----------------|------------|------------------------|
| fixed, 1   | 319 s | 14/16 | 2.63 | 2 | 0 | 19.0 s |
| fixed, 4   | 221 s | 14/16 | 3.80 | 2 | 2 | 22.3 s |
| adaptive | 143 s | 14/16 | **5.87** | 1 | 0 | 24.2 s |

The 2 abandoned tasks in each configuration are historical commits that do not compile outside their
original order. Verification really catches them (`could not compile tmrw`): this is the expected
behaviour.

## Reading

- **Adaptive batches: 2.2 times the throughput of one-by-one verification**, and 1.5 times that of
  fixed batches of 4. The batch grows when the queue gets longer and shrinks after a failure, which
  avoids paying for bisections on large batches.
- **A verification costs a bit more on a batch** (24 s instead of 19 s), but this cost is spread over
  about 3 changesets.
- **Bisection works**: faulty changesets are isolated and the others merged.
- A single measurement per configuration: to be repeated before fixing numbers. The order of
  magnitude (about ×2) is clearly above the observed noise (±10 %).

This confirms the choice in ADR 0002: adaptive batches with bisection.

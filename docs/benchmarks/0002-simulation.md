# Bench 0002 — end-to-end simulation (simulated agents + merge queue)

Date: 2026-12-08. `bench/sim.py` and `bench/matrix.sh`, raw results in `bench/results/0002.jsonl`.
The simulation starts from a frozen copy of tomorrow-code (`/tmp/tsrc-src.git`) and runs with nice 19
and ionice idle, without compilation, so as not to disturb ongoing work.

Each recent commit of tomorrow-code becomes a task (16 in total). A simulated agent:
1. opens a workspace on the current head of main;
2. "thinks" for 10 s;
3. applies the commit's diff;
4. produces a real Git commit as its changeset.

The merge queue merges by cherry-pick (3-way), batches hold at most B changesets, and each
verification lasts 5 s (simulated). The three modes produce the same kind of changeset and go
through the same queue.

| Mode | N | B | Total time | Merges/min | Management cost per task |
|------|---|---|--------------|------------|---------------------------|
| git     | 4 | 1 | 107 s | 8.4  | 3.9 s |
| tsrc    | 4 | 1 | 98 s  | 9.2  | 0.9 s |
| overlay | 4 | 1 | 119 s | 7.6  | 2.6 s |
| git     | 4 | 4 | 70 s  | 13.7 | 1.2 s |
| tsrc    | 4 | 4 | 79 s  | 12.1 | 0.3 s |
| overlay | 4 | 4 | 70 s  | 13.7 | 0.3 s |
| git     | 8 | 1 | 104 s | 8.1  | 4.3 s |
| tsrc    | 8 | 1 | 98 s  | 8.6  | 2.2 s |
| overlay | 8 | 1 | 87 s  | 10.4 | 0.2 s |
| git     | 8 | 4 | 69 s  | 14.0 | 6.5 s |
| tsrc    | 8 | 4 | 58 s  | 16.5 | 0.4 s |
| overlay | 8 | 4 | 58 s  | 16.5 | 1.0 s |

No conflict at merge time. Rejections on the agent side (3 to 8 per run) come from historical
commits that depend on each other: this is an artifact of the replay, identical in all modes. Each
configuration was measured only once: treat differences of ±10 % as noise.

## What this shows

1. **The bottleneck is the merge queue, not the workspaces.** With B=1, going from 4 to 8 agents
   gains nothing (about 8 merges/min), because verifications run one after the other. With batches
   of 4, throughput rises by 50 to 90 % whatever the mode. This is Scion's lesson: merge throughput
   decides everything.
2. **Light workspaces (tsrc, overlay) cut the management cost per task by 4 to 15 times**, but this
   cost only matters once the queue is no longer the bottleneck: at N=8 and B=4, they give +18 %
   throughput compared with git. With real agents (several minutes of thinking per task), the
   throughput gain will be small. The real gain is **density** (how many agents per machine) and
   **memory and disk**.
3. **overlayfs does as well as tsrc-fs**, in the kernel, without a daemon, provided the `volatile`
   option is used (without it, each unmount forces a sync of the whole file system: 0.3 to 8 s). It
   does not see writes live, so it allows neither early conflict detection nor automatic
   provenance.

## Consequences for ADR 0001 (to be validated)

- **Priority 1: the merge queue** (batches, incremental verification, bisection, adaptive batches).
  This is where throughput is decided.
- **Workspaces: overlayfs by default**, in a user namespace with `volatile`, with no root and no FUSE
  daemon to maintain. tsrc-fs becomes optional, reserved for what requires seeing writes (early
  detection, provenance as work happens). The hybrid overlayfs + fanotify option can also be tested.
- Both light modes rely on a shared, incremental snapshot (hard links plus modified files), which
  costs about 75 ms per merge.

## Limits

Simulated agents rather than real LLMs, simulated verification, at most 8 agents, one measurement
per configuration, a single repository.

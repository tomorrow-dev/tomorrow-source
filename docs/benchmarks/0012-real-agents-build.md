# Bench 0012 — real agents on a project with a real build: Git worktrees against tomorrow-source

Date: 2026-12-09. `bench/real_agents_build.py`, raw results in `bench/results/0012.jsonl`.

## Setup

- **Repository:** [sharkdp/fd](https://github.com/sharkdp/fd), a Rust command-line tool (about 4,000 lines of Rust,
  about 100 dependencies). A cold `cargo test` build takes 139 s on 2 cores; a warm one takes 1.8 s.
- **Agents:** 4 Claude Code agents (Sonnet, headless, tool allowlist), 2 cores each (`CARGO_BUILD_JOBS=2`), the whole
  run capped at 8 of 16 cores.
- **Tasks:** 8 small helpers in `src/filesystem.rs`, each with unit tests, so every task touches the same file.
- **Integration, identical in both modes** (the best one found in bench 0011): each agent integrates its own work
  with a script that takes a lock, rebases on `main` with Git's `merge=union` on `*.rs`, runs `cargo test` and moves
  `main` forward.
- **Only the workspace differs:**
  - **git-sccache:** one Git worktree per agent with its own `target/`, and a private sccache warmed by one build
    beforehand: the strong do-it-yourself baseline.
  - **ws-layers:** one `ws.sh` workspace per agent (overlayfs in a user namespace, real `.git`, the same path for
    every agent, the real user), with a write layer over one warm, shared `target/` (bench 0006).

Each mode ran twice, alternating. "Seed" is the one-off warm-up (sccache build, or warm `target/`), outside the wall
time.

## Results

| Mode | Run | Integrated | Wall | Seed | Turns | Cost (API equivalent) | Disk | `main` tests |
|------|-----|------------|------|------|-------|-----------------------|------|--------------|
| git-sccache | 1 | 8/8 | 35.3 min | 3.2 min | 61 | $1.27 | 4,669 MB | pass |
| ws-layers   | 1 | 8/8 | 3.1 min  | 1.3 min | 148 | $1.13 | 1,496 MB | pass |
| git-sccache | 2 | 8/8 | 26.6 min | 1.8 min | 83 | $1.25 | 4,709 MB | pass |
| ws-layers   | 2 | 8/8 | 5.3 min  | 2.6 min | 146 | $1.17 | 1,426 MB | pass |

| Mean | git-sccache | ws-layers | Difference |
|------|-------------|-----------|------------|
| Wall time | 31.0 min | **4.2 min** | **7.4× faster** |
| Wall time, seed included | 33.5 min | 6.2 min | 5.4× faster |
| Cost | $1.26 | **$1.15** | −9% |
| Disk | 4.7 GB | **1.5 GB** | −69% |
| Tasks integrated | 16/16 | 16/16 | same |

## What it shows

- **With a real build, the workspace decides the outcome.** Same agents, same tasks, same integration: tomorrow-source
  workspaces finish 7.4 times faster, for slightly less money and a third of the disk.
- **Git worktrees spend their time compiling, not thinking.** The baseline used only 61 to 83 agent turns in 27 to 35
  minutes. Each worktree is a different directory, so even a warm sccache served only 23% of the compilations
  (649 hits for 2,195 misses in run 2): its cache keys depend on paths, as bench 0004 predicted. Every agent rebuilt
  most of the project, four agents competed for the cores, and every integration ran `cargo test` under the lock.
- **tomorrow-source agents start from a warm build at the same path.** Each one rebuilds only what its change
  touches, so a test cycle takes seconds. They take more turns (about 147) because each turn is cheap: they iterate
  instead of waiting, and the total cost is still lower.
- **The gain should grow with the size of the build.** In worktrees, the cost is roughly agents × full build; in
  tomorrow-source it is one warm build plus each agent's incremental rebuild. fd is a medium project; a workspace with
  dozens of crates should widen the gap. That is an extrapolation until it is measured.

## What it does not fix

- **Union merges break Rust code.** `merge=union` keeps both sides of a conflict, which in Rust duplicates imports and
  sometimes whole functions. Both modes paid for it with "Fix merge" commits; it costs tomorrow-source seconds and
  worktrees minutes, but it is waste either way. A syntax-aware merge is the next lever.
- **Token cost barely moves.** The gain is wall time, CPU and disk, which is to say how many agents a machine can
  run, not the model bill.

## Limits

Two runs per mode, one repository, one model, small tasks. A heavy build by another user ran on the machine during
git-sccache run 2, which was nonetheless the faster of the two Git runs.

# Bench 0013 — real agents on a large Cargo workspace: Git worktrees against tomorrow-source

Date: 2026-12-09. `bench/real_agents_build.py --project tmrw`, raw results in `bench/results/0013.jsonl`.

## Setup

The protocol of [bench 0012](0012-real-agents-build.md), on a larger project:

- **Repository:** [Tomorrow Code](https://github.com/tomorrow-dev/tomorrow-code), a Cargo workspace of 19 crates,
  from a frozen mirror.
- **Tasks:** the same 8 path helpers, in `crates/tmrw-policy/src/path.rs`, each with unit tests.
- **Verification:** `cargo test -q -p tmrw-policy --lib`, for the agents and in the integration script. It builds
  `tmrw-policy` and its dependencies (tree-sitter, `tmrw-config`, `tmrw-sandbox`…), not the whole workspace.
- **Agents:** **2** Claude Code agents (Sonnet, headless, tool allowlist), 2 cores each. A first attempt with 4 agents
  was stopped by the machine running out of memory in the Git worktrees mode (4 full builds side by side on a shared
  15 GB machine); this is part of the result.
- **Integration and workspaces:** identical to bench 0012 (lock, rebase with `merge=union` on `*.rs`, test, move
  `main`; Git worktrees with a warm private sccache against `ws.sh` workspaces over a warm shared `target/`).

One run per mode, on a machine shared with other work.

## Results

| Mode | Wall time | Integrated | Sessions | Turns | Cost (API equivalent) | Disk | Seed |
|------|-----------|------------|----------|-------|------------------------|------|------|
| Git worktrees + warm sccache | 18.5 min | 8/8 | 8 | 62 | $0.89 | 8.6 GB | 1.2 min |
| Tomorrow Source workspaces | **10.4 min (1.8× faster)** | 8/8 | 8 | 86 | $0.93 (+4%) | **1.4 GB (−84%)** | 3.8 min |

`main` passes its tests at the end of both runs.

## Reading

- **Faster and far lighter, but the gap is smaller than on fd** (1.8× against 7.4×). With 2 agents instead of 4,
  fewer builds compete for the cores, which helps the worktrees most; and the verification builds one crate, so the
  build each worktree redoes is smaller than the whole workspace.
- **Disk is where a large project shows:** each worktree carries its own `target/` of several gigabytes; the
  workspaces share one. This is also what stopped the 4-agent worktree run: memory and disk grow with agents × build.
- **Cost is a wash** (+4%): agents in workspaces took more turns because each turn returned faster.
- **The seed is longer for workspaces** (3.8 min against 1.2): the warm `target/` is built without sccache. It is paid
  once per base, not per agent.

## Limits

- One run per mode, 2 agents, a shared machine: the wall times carry noise. A 4-agent run of the workspace mode alone
  took 2.7 min, which shows how much load on the machine weighs.
- The verification covers one crate. A workspace-wide verification would widen the gap; it was not measured.

# Bench 0014 — the `tsrc` binary holds the result of the prototype

Date: 2026-12-09. `bench/real_agents_build.py --tsrc`, raw results in `bench/results/0014.jsonl`.

## Setup

The workspace mode of [bench 0012](0012-real-agents-build.md) (fd, 4 Claude Code agents, the same 8 tasks), with the
Rust implementation instead of the prototypes:

- workspaces made and entered with `tsrc ws create` and `tsrc ws run` instead of `bench/ws.sh`;
- integration with `tsrc integrate` instead of the bench's script, the verification declared in a `tsrc.toml`
  committed on `main` (`[verify] command = "cargo test -q"`); union merges on `*.rs` stay in `info/attributes`, as in
  bench 0012, so both integrations merge the same way.

One run.

## Results

| Implementation | Wall time | Integrated | Sessions | Turns | Cost (API equivalent) | Disk |
|----------------|-----------|------------|----------|-------|------------------------|------|
| Prototypes (bench 0012, mean of 2) | 4.2 min | 16/16 | 16 | 148, 150 | $1.15 | 1.5 GB |
| **`tsrc` binary** | **3.7 min** | **8/8** | 8 | 140 | $1.18 | 1.7 GB |

`main` passes its tests at the end. Git worktrees with a warm sccache took 31.0 min on the same tasks (bench 0012).

## Reading

The Rust implementation reproduces the prototype's result: same speed (within run-to-run noise), same success, same
cost. Agents used `tsrc integrate` and its messages without any change to their prompt beyond the command name.

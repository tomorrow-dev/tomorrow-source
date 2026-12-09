<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/source-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/source-light.svg">
    <img alt="Tomorrow Source" src="docs/assets/brand/source-light.svg" width="420">
  </picture>
</p>

<p align="center">
  <strong>Source control built for fleets of coding agents.</strong><br>
  Instant workspaces · adaptive merge queue · any language · written in Rust
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-09090b"></a>
  <img alt="Status: research preview" src="https://img.shields.io/badge/status-research%20preview-09090b">
  <img alt="Platform: Linux" src="https://img.shields.io/badge/platform-linux-09090b">
</p>

<p align="center">
  <a href="docs/internal/adr/0002-layered-daemon-overlay-first-merge-queue.md">Architecture</a> ·
  <a href="#what-we-have-shown-so-far">Benchmarks</a> ·
  <a href="docs/backlog.md">Roadmap</a> ·
  <a href="https://github.com/orgs/tomorrow-dev/discussions">Discussions</a>
</p>

---

> **Research preview.** Tomorrow Source is not a product you can install yet. This repository holds the
> architecture decisions, the benchmarks that back them, and the prototypes used to measure. Everything below is
> either measured and linked, or explicitly listed as still to prove.

## Git was built for people. Agents need something else.

Git assumes a few humans, each with a full copy of the repository, making a handful of commits a day. A team that
runs coding agents breaks every one of those assumptions: ten, fifty, a hundred agents work on the same repository
at once, each one needs its own isolated checkout, and together they produce more changes than anyone can merge by
hand.

With plain Git, every agent pays for a full checkout, a full build, its own rebase and its own conflicts. The cost
grows with the number of agents times the size of the repository, and the merge step becomes the bottleneck. In
October 2026 Anthropic described the same problem at monorepo scale and replaced Git internally with a system called
Scion. It is not public, and it targets one very large monorepo.

Tomorrow Source brings the same ideas to everyone else: any repository, any language, one machine to start with.

## How it works

Agents never touch Git directly. A daemon on each machine gives them workspaces, collects their changes and
integrates them through a merge queue. Git is still the format for changes and stays at the edge for publishing to
GitHub.

| Layer | Role | First implementation | Later |
|-------|------|----------------------|-------|
| **Workspaces** | An isolated working tree per agent | overlayfs in a user namespace over one shared snapshot: the agent sees a full repository with a real `.git`, at the same path for every agent, under its own user | An optional FUSE layer that sees every write as it happens, for early conflict detection |
| **Changesets** | What an agent produced | A Git commit built from the agent's write layer, deletions included, build artifacts excluded via `.gitignore` | Provenance for each change: task, agent, model, prompt, verification ([tomorrow-trace](docs/spec/tomorrow-trace.md)) |
| **Merge queue** | Integrating many changes safely | Adaptive batches, a 3-way merge, verification limited to the packages a batch touches, and bisection when a batch fails | Speculative integration |
| **Store** | History and objects | Git objects behind an interface | A native content-addressed store with an append-only operation log, then several machines |

The core only ever deals with three things every project has: **POSIX files, a declared verification command, and
Git**. Nothing in it is specific to a language. Ecosystem adapters for Cargo, Go, pnpm, npm, Composer, CMake and
others only speed things up: they compute the verification scope and share build caches.

## What we have shown so far

All measurements come from one Linux machine with 16 cores, at most 25 workspaces, and simulated agents that replay
the real commit history of [Tomorrow Code](https://github.com/tomorrow-dev/tomorrow-code). Each configuration was run
once, so treat differences under about 10% as noise.

| Finding | Result | Details |
|---------|--------|---------|
| A workspace is almost free | 2 to 110 ms to create instead of 0.3 to 2.3 s for a Git worktree; 4 KB of disk instead of 29 MB; no daemon with overlayfs, 3.5 MB of RAM with the FUSE prototype | [bench 0001](docs/benchmarks/0001-fuse-vs-worktrees.md) |
| Builds are not slower | Same `cargo check` time inside a workspace | [bench 0001](docs/benchmarks/0001-fuse-vs-worktrees.md) |
| **Throughput is decided by the merge queue** | Doubling the number of agents changes nothing on its own; adaptive batches integrate **2.2×** more changes per minute than one-by-one verification, with real compilation | [bench 0002](docs/benchmarks/0002-simulation.md), [bench 0003](docs/benchmarks/0003-real-verification.md) |
| Broken changes are isolated | Bisection rejects the change that breaks the build and integrates the rest | [bench 0003](docs/benchmarks/0003-real-verification.md) |
| Shared build caches pay off, on one condition | A shared build directory uses 4× less CPU and rebuilds in 0.8 s, **if every agent sees its code at the same path** | [bench 0004](docs/benchmarks/0004-cache-build.md) |
| Layered build artifacts work | Each agent gets a write layer over one warm, shared build output: 3 agents recompile their own change in 24 s with 26 s of CPU and 20 MB of disk in total, instead of 146 s, 550 s and 1,080 MB with one build directory each | [bench 0006](docs/benchmarks/0006-layered-build-artifacts.md) |
| Moving an agent's base forward pays off | Refreshing the workspace base while the agent works, when `main` did not touch its files: every task lands (16/16 instead of 14/16) and wasted attempts drop from 8 to 5 on average, at no throughput cost | [bench 0008](docs/benchmarks/0008-stale-bases.md) |
| Agents share a machine fairly | Per-agent cgroups (1 core, 1 GiB, no root) cost nothing and cut the p95 build latency by a third at 8 agents; an agent that builds needs about 1 core and 0.5 GB | [bench 0009](docs/benchmarks/0009-density.md) |
| **With real agents, the current merge queue loses to plain Git** | 4 Claude Code agents, 8 tasks that all touch the same files: Git worktrees, where each agent rebases and integrates its own work, land 8/8 in 8 sessions; tomorrow-source lands 7/8 in 13 sessions for about 20% more cost, because every conflict the queue finds costs a whole new agent session. Conflicts must be resolved by the agent that wrote the change, in its session | [bench 0010](docs/benchmarks/0010-real-agents.md) |
| **On a small repository, plain Git with `merge=union` is the setup to beat** | After the fixes (in-session sync, union merges), tomorrow-source lands 8/8 tasks and beats plain Git worktrees by about a quarter on time; but plain worktrees given Git's own `merge=union` match it, with 25% fewer agent turns. Workspaces only pay off where there is a real build | [bench 0011](docs/benchmarks/0011-real-agents-sync-union.md) |
| Workspaces behave like a normal filesystem | 23 of 24 behaviours identical to a normal clone (locks, mmap, SQLite WAL, inotify, sockets, hard links, xattrs, Git…); renaming a directory that comes from the base fails without privileges; `ws.sh switch` moves the workspace to FUSE, keeping its changes, and `git mv` then works | [bench 0007](docs/benchmarks/0007-conformance.md) |
| Any ecosystem behaves as in a normal checkout | TypeScript (npm, pnpm, Bun), Go, C, C++, Python, PHP, Zig and Perl; up to 20,000 artifact files per workspace, none of them in the changeset | [bench 0005](docs/benchmarks/0005-ecosystems.md) |

## What is still open

- **Real agents, after the fix.** Bench 0010 shows the integration model must change: agents sync and resolve
  conflicts in their own session, trivial conflicts are merged without an agent. Then measure again.
- **Density with real agents.** Real agents mostly wait on the model and build only now and then: how many fit.
- **Layered build artifacts beyond Rust.** The same mechanism on `node_modules` and a C/C++ build, and how often to
  rebuild the warm base as `main` moves.
- **Renaming directories.** Triggering the switch to FUSE automatically, and how often real tasks need it.
- **Early conflict detection, crash recovery**, then scaling past one machine.

The full list is in the [roadmap](docs/backlog.md).

## Reproduce the benchmarks

Linux with unprivileged user namespaces, Git, Python 3, Rust and `fusermount3`. Every script runs at the lowest CPU
and I/O priority and works on copies under `/tmp`, never on the repository you point it at.

```sh
# A frozen copy of the repository to replay
git clone --mirror https://github.com/tomorrow-dev/tomorrow-code /tmp/tsrc-src.git

# Workspaces against Git worktrees (FUSE prototype)
cargo build --release --manifest-path bench/tsrc-fs/Cargo.toml --target-dir /tmp/tsrc-target
bench/run.sh /path/to/a/checkout 1 5 10

# End-to-end simulation: agents and merge queue
python3 bench/sim.py /tmp/tsrc-src.git --backend overlay --agents 8 --tasks 16 --batch 0 --verify check --warm

# Shared build caches, ecosystems, universal workspace
bench/build-cache.sh 3 tmrw-core
bench/polyglot.sh
bench/ws.sh create <repo.git> <sha> <snapshot> <workspace>
```

## Repository layout

```
bench/              Prototypes and benchmark scripts (tsrc-fs, ws.sh, sim.py, …), see bench/README.md
bench/results/      Raw results behind each benchmark note
docs/benchmarks/    One note per benchmark: setup, numbers, findings, limits
docs/internal/adr/  Architecture decisions: 0002 is current, 0001 is kept for history
docs/spec/          tomorrow-trace, the provenance format for agent changes
docs/backlog.md     Roadmap
scripts/check.sh    Every check, in one command
```

See [CONTRIBUTING.md](CONTRIBUTING.md) to run the checks and add a benchmark, and the
[documentation index](docs/README.md) for every note.

## Tomorrow Code and Tomorrow Skills

[Tomorrow Code](https://github.com/tomorrow-dev/tomorrow-code) is the coding agent that runs on your own machine and
keeps working while you sleep. Once Tomorrow Source has proven itself, it will become a native option there for
running many agents in parallel. [Tomorrow Skills](https://github.com/tomorrow-dev/tomorrow-skills) gives those agents
the discipline of a senior engineering team.

## License

Tomorrow Source is licensed under the [Apache License, Version 2.0](LICENSE).

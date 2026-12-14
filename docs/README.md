# Documentation

Tomorrow Source is a research preview: the documentation is the architecture, the evidence behind it and the plan.

## Architecture

- [ADR 0005 — workspaces, snapshots and holders under a per-repository state root](internal/adr/0005-per-repository-state-root.md):
  what names, `list` and garbage collection rest on.
- [ADR 0004 — a threaded host enters a workspace through a re-executed helper](internal/adr/0004-namespace-helper-for-threaded-hosts.md):
  how an async host runs and destroys workspaces without `unsafe`.
- [ADR 0003 — lightweight workspaces with shared warm builds, agents that integrate their own work](internal/adr/0003-workspaces-and-self-integration.md):
  the current design, decided by the real-agent benchmarks.
- [ADR 0002 — layered daemon, merge queue first, overlayfs by default](internal/adr/0002-layered-daemon-overlay-first-merge-queue.md):
  superseded in part by 0003, kept for history.
- [ADR 0001 — provenance protocol, then an orchestrator on jj](internal/adr/0001-protocol-then-orchestrator-on-jj.md):
  superseded in part by 0002, kept for history.
- [tomorrow-trace](spec/tomorrow-trace.md): the draft provenance format for changes made by agents.

## Benchmarks

| # | Question | Note |
|---|----------|------|
| 0001 | Are FUSE workspaces cheaper than Git worktrees? | [0001](benchmarks/0001-fuse-vs-worktrees.md) |
| 0002 | End to end, where is the bottleneck? | [0002](benchmarks/0002-simulation.md) |
| 0003 | Which batching wins with real compilation? | [0003](benchmarks/0003-real-verification.md) |
| 0004 | How should agents share build caches? | [0004](benchmarks/0004-cache-build.md) |
| 0005 | Do ecosystems behave as in a normal checkout? | [0005](benchmarks/0005-ecosystems.md) |
| 0006 | Do layered build artifacts work? | [0006](benchmarks/0006-layered-build-artifacts.md) |
| 0007 | Does a workspace behave like a normal filesystem? | [0007](benchmarks/0007-conformance.md) |
| 0008 | Should an agent's base follow `main` while it works? | [0008](benchmarks/0008-stale-bases.md) |
| 0009 | How many agents fit on one machine, and do per-agent limits help? | [0009](benchmarks/0009-density.md) |
| 0010 | With real agents, does tomorrow-source beat plain Git worktrees? | [0010](benchmarks/0010-real-agents.md) |
| 0011 | After the fixes, and against Git with `merge=union`? | [0011](benchmarks/0011-real-agents-sync-union.md) |
| 0012 | With real agents on a project with a real build? | [0012](benchmarks/0012-real-agents-build.md) |
| 0013 | With real agents on a large Cargo workspace? | [0013](benchmarks/0013-real-agents-large-workspace.md) |
| 0014 | Does the `tsrc` binary hold the prototype's result? | [0014](benchmarks/0014-tsrc-binary.md) |
| 0015 | Do warm layers work beyond Rust (npm, CMake)? | [0015](benchmarks/0015-warm-layers-beyond-rust.md) |
| 0016 | Does pnpm work in a warm layer? | [0016](benchmarks/0016-pnpm-warm-layer.md) |

## Integration

- [Tomorrow Code](integration/tomorrow-code.md): where Tomorrow Source plugs in, and how a host process reaches a
  workspace (`tsrc ws hold`, `tsrc ws exec`).

## Plan

- [Backlog](backlog.md): what is next, in order.

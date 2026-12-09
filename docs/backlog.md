# Backlog

Reference: [ADR 0002](internal/adr/0002-layered-daemon-overlay-first-merge-queue.md). Rule for every test with real
agents: they run through a subscription via the agent's CLI, never through an API key.

## Next

1. **Fix the integration model, then rerun bench 0010**: `tsrc sync` so the agent refreshes its base and resolves
   conflicts in its own session before submitting; union merge for additive conflicts; skip the queue's re-run
   when a change was tested on the exact `main` it lands on. Rerun with 2 repetitions per mode.
2. **More ecosystems**: 10 validated (bench 0005). Not testable on this machine: Java (JDK 8 too old), Gradle/Kotlin,
   C# (dotnet), Ruby, Elixir, Haskell, OCaml, Swift, Dart.
3. **Directory renames**: trigger `ws.sh switch` automatically, and measure how often real tasks need it.
4. **Layered build artifacts beyond Rust**: `node_modules` and a C/C++ build; how often to rebuild the warm base.

## Build

5. Cargo workspace skeleton: `tsrc-store`, `tsrc-ws`, `tsrc-queue`, `tsrc-daemon`.
6. `tsrc-queue`: adaptive batches, bisection, `tsrc.toml` (command and scope, Cargo detected automatically).
7. `tsrc-ws`: overlayfs in a user namespace, `volatile`, same path for every agent, real user, `.git` sharing the
   object store, layered build artifacts, base refresh, switch to tsrc-fs; `fs-test.sh` and the conformance suite
   on both modes.
8. `tsrc-daemon`: operation log, crash recovery, per-agent cgroups, `tsrc` CLI.
9. MCP server and `tomorrow-trace` crate.
10. tsrc-fs as an option: LRU cache of descriptors, multithreaded, early conflict detection.
11. Native storage, then several machines.

## Done

| Item | Result |
|------|--------|
| FUSE workspaces against Git worktrees | [bench 0001](benchmarks/0001-fuse-vs-worktrees.md) |
| End-to-end simulation | [bench 0002](benchmarks/0002-simulation.md): the merge queue is the bottleneck |
| Real verification, adaptive batches | [bench 0003](benchmarks/0003-real-verification.md): ×2.2 over one by one |
| Shared build caches | [bench 0004](benchmarks/0004-cache-build.md): same path for every agent is the key |
| Ecosystems in a workspace | [bench 0005](benchmarks/0005-ecosystems.md): 7 ecosystems, no difference |
| Layered build artifacts (Rust) | [bench 0006](benchmarks/0006-layered-build-artifacts.md): 6× faster, 54× less disk |
| Behaviour conformance suite | [bench 0007](benchmarks/0007-conformance.md): 23/24; directory rename handled by `ws.sh switch` |
| Stale bases | [bench 0008](benchmarks/0008-stale-bases.md): every task lands, wasted attempts −40% |
| Density and per-agent cgroups | [bench 0009](benchmarks/0009-density.md): ~1 core and 0.5 GB per building agent |
| Changeset follows `.gitignore` | `sim.py` (`drop_ignored`) |
| Universal workspace: real `.git`, real user, fixed path | `bench/ws.sh` |
| Docs in English | ADRs, spec and benchmark notes |
| Real agents, first series | [bench 0010](benchmarks/0010-real-agents.md): the queue loses to plain Git (7/8, 13 sessions vs 8/8, 8) |

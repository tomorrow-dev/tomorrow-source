# Benchmarks and prototypes

Research code: the scripts that produced the evidence behind the design, kept so anyone can reproduce it. They are
not the product and are not maintained as such; `tsrc` lives in [crates](../crates). `ws.sh` and `tsrc-fs` are the
prototypes the crates were built from.

Everything here runs on Linux with unprivileged user namespaces, at the lowest CPU and I/O priority, on copies under
`/tmp`. Each benchmark has a note in [docs/benchmarks](../docs/benchmarks) and raw results in [results](results).

Most scripts replay a frozen copy of a real repository:

```sh
git clone --mirror https://github.com/tomorrow-dev/tomorrow-code /tmp/tsrc-src.git
```

## Prototypes

| Path | What it is |
| --- | --- |
| `tsrc-fs/` | FUSE workspace: a shared read-only snapshot and a write layer per agent; deletions are whiteout files. `cargo build --release` |
| `ws.sh` | Universal workspace: overlayfs in a user namespace, the same path for every agent, the real user, a real `.git` sharing the object store, optional layered build artifacts (`TSRC_LAYERS`). `ws.sh switch` moves a workspace to tsrc-fs, keeping its changes, when a directory from the base must be renamed. |
| `sim.py` | Simulated agents replaying a repository's history, and a merge queue with fixed or adaptive batches, bisection and optional base refresh. |

## Benchmarks

| Script | Note | Measures |
| --- | --- | --- |
| `run.sh`, `fs-test.sh` | 0001 | FUSE workspaces against Git worktrees; correctness of the FUSE layer |
| `matrix.sh` | 0002 | End-to-end throughput by workspace kind, agent count and batch size |
| `matrix-verify.sh` | 0003 | Merge queue with real `cargo check` |
| `build-cache.sh` | 0004 | Build directories per agent, sccache, shared |
| `polyglot.sh` | 0005 | Install and verify in a workspace against a normal checkout, across ecosystems |
| `build-layers.sh` | 0006 | A warm shared build output with a layer per agent |
| `conformance.sh`, `conformance.py` | 0007 | 24 filesystem behaviours, workspace against a normal clone |
| `matrix-refresh.sh` | 0008 | Stale bases with and without automatic refresh |
| `real_agents_build.py` | 0012, 0013, 0014 | Real agents on fd or Tomorrow Code (`--project`, Rust): Git worktrees with sccache against `ws.sh` workspaces with a warm shared build |
| `warm-layers.sh` | 0015 | Warm build layers beyond Rust with `tsrc ws warm`: npm `node_modules`, CMake build directories |
| `real_agents.py` | 0010, 0011 | Real Claude Code agents: Git worktrees against tomorrow-source workspaces and merge queue |
| `density.sh` | 0009 | N agents building at once, with and without per-agent cgroup limits |

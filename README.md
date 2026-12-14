<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/source-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/source-light.svg">
    <img alt="Tomorrow Source" src="docs/assets/brand/source-light.svg" width="420">
  </picture>
</p>

<p align="center">
  <strong>Source control built for fleets of coding agents.</strong><br>
  Instant workspaces · shared warm builds · any language · Git underneath
</p>

<p align="center">
  <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-09090b"></a>
  <img alt="Status: research preview" src="https://img.shields.io/badge/status-research%20preview-09090b">
  <img alt="Platform: Linux" src="https://img.shields.io/badge/platform-linux-09090b">
</p>

<p align="center">
  <a href="#the-result">The result</a> ·
  <a href="docs/adr/0003-workspaces-and-self-integration.md">Architecture</a> ·
  <a href="#everything-we-measured">Benchmarks</a> ·
  <a href="docs/backlog.md">Roadmap</a> ·
  <a href="https://github.com/orgs/tomorrow-dev/discussions">Discussions</a>
</p>

---

> **Research preview.** Tomorrow Source is not a released product yet. This repository holds the architecture
> decisions, the benchmarks that back them, and a first `tsrc` command (workspaces and self-integration, Linux). Every number below is
> measured, linked to its benchmark note and raw data, and reported with its limits.

## The result

Four Claude Code agents, the same eight tasks on [fd](https://github.com/sharkdp/fd), a Rust project with about a
hundred dependencies. Same model, same tasks, same way of integrating: each agent rebases, runs `cargo test` and
merges its own work. **Only the workspace changes.**

| | Git worktrees + warm sccache | Tomorrow Source workspaces |
|---|---|---|
| **Time for the 8 tasks** | 31.0 min | **4.2 min (7.4× faster)** |
| Tasks merged, tests green on `main` | 16/16 | 16/16 |
| Agent cost (API equivalent) | $1.26 | **$1.15 (−9%)** |
| Disk | 4.7 GB | **1.5 GB (−69%)** |

Mean of two runs per mode; [bench 0012](docs/benchmarks/0012-real-agents-build.md).

**Why.** With worktrees, every agent works in a different directory, so it rebuilds most of the project: even a warm
sccache served only 23% of the compilations, because its cache depends on paths. The agents spent their time waiting
for `cargo`: 61 to 83 turns in half an hour. With Tomorrow Source, every agent sees the repository at the same path,
on top of one build that is already warm, and rebuilds only what its change touches. A test cycle takes seconds, so
agents iterate instead of waiting.

**Where it helps, and where it does not.**

| Project | Best setup measured | Benchmark |
|---------|---------------------|-----------|
| A real build (Rust, C++, large TypeScript) | **Tomorrow Source: 7.4× faster than worktrees** | [0012](docs/benchmarks/0012-real-agents-build.md) |
| A large Cargo workspace (Tomorrow Code), 2 agents | **Tomorrow Source: 1.8× faster, −84% disk** | [0013](docs/benchmarks/0013-real-agents-large-workspace.md) |
| No build, small repository (a Python library) | Plain Git worktrees with `merge=union` match Tomorrow Source | [0011](docs/benchmarks/0011-real-agents-sync-union.md) |

The gain comes from the build. On a 19-crate workspace the time gap is smaller with 2 agents (1.8×), and disk shows
it most: worktrees need 8.6 GB against 1.4 GB, and their 4-agent run ran out of memory on a 15 GB machine.

## Git was built for people. Agents need something else.

Git assumes a few humans, each with a full copy of the repository, making a handful of commits a day. A team that
runs coding agents breaks those assumptions: many agents work on the same repository at once, each needs an isolated
checkout, and each pays for its own build. The cost grows with the number of agents times the size of the build. In
October 2026 Anthropic described the same problem at monorepo scale and replaced Git internally with a system called
Scion; it is not public, and it targets one very large monorepo.

Tomorrow Source brings the useful part to everyone else: any repository, any language, one machine to start with,
and Git underneath.

## How it works

A daemon on each machine gives every agent a workspace, then gets out of the way.

| Piece | What it does | Measured |
|-------|--------------|----------|
| **Workspaces** | overlayfs in a user namespace over one shared snapshot of `main`: a full repository with a real `.git`, at the same path for every agent, run as the real user. Created in milliseconds, 4 KB until the agent writes | [0001](docs/benchmarks/0001-fuse-vs-worktrees.md), [0007](docs/benchmarks/0007-conformance.md) |
| **Shared warm builds** | Build outputs (`target/`, `node_modules/`, `build/`, `.venv/`…) are layers over one warm output built once; each agent writes only its own layer | [0006](docs/benchmarks/0006-layered-build-artifacts.md), [0012](docs/benchmarks/0012-real-agents-build.md) |
| **Self-integration** | The agent rebases, resolves its conflicts in its own session, verifies and merges under a lock. Conflicts never go to a fresh session, which costs far more | [0010](docs/benchmarks/0010-real-agents.md), [0011](docs/benchmarks/0011-real-agents-sync-union.md) |
| **Per-agent limits and freshness** | A cgroup per agent (CPU, memory, no root); the workspace base follows `main` while the agent works | [0008](docs/benchmarks/0008-stale-bases.md), [0009](docs/benchmarks/0009-density.md) |

The core only deals with what every project has: **POSIX files, a declared verification command, and Git**. Nothing
in it is specific to a language. The design is [ADR 0003](docs/adr/0003-workspaces-and-self-integration.md).

## Try the `tsrc` command

Linux with unprivileged user namespaces (most distributions; on Ubuntu 24.04 and later, AppArmor's
`kernel.apparmor_restrict_unprivileged_userns` must be 0) and Git. macOS, Windows and most containers cannot mount the
workspaces; `tsrc integrate` works everywhere.

Static binaries for Linux x86_64 are attached to each [release](https://github.com/tomorrow-dev/tomorrow-source/releases):

```sh
v=0.1.0; u=https://github.com/tomorrow-dev/tomorrow-source/releases/download/v$v
curl -fsSLO "$u/tsrc-$v-x86_64-linux.tar.gz" -O "$u/SHA256SUMS" && sha256sum -c --ignore-missing SHA256SUMS
tar -xzf "tsrc-$v-x86_64-linux.tar.gz" -C ~/.local/bin   # tsrc and tsrc-fs, side by side
```

Or from source, with Rust:

```sh
cargo install --locked --git https://github.com/tomorrow-dev/tomorrow-source --tag v0.1.0 tsrc-cli
```

`tsrc ws` needs `tsrc-fs` next to it only for the FUSE backend (`tsrc ws switch`): from a clone,
`cargo build --release --manifest-path bench/tsrc-fs/Cargo.toml` and copy `bench/tsrc-fs/target/release/tsrc-fs`
next to `tsrc`, or point `TSRC_FS` at it. The FUSE backend is experimental.

```sh

# One named workspace per agent, kept in the repository's state root (.git/tsrc), over a shared snapshot.
# A path (./ws, /tmp/ws) works wherever a name does; --repo picks another repository than the current one.
cd path/to/repo
tsrc ws create  agent-1 --branch fix-login   # new branch on HEAD, or resumes fix-login; prints the directory
LAYERS=$(tsrc ws warm main)     # warm builds from tsrc.toml, in .git/tsrc/warm, reused while lockfiles stay
tsrc ws run     agent-1 --layer "$LAYERS" --cpu 200% --memory 4G -- claude -p "…"   # at /tmp/tsrc-work
tsrc ws refresh agent-1 main      # follow main if no file overlaps
tsrc ws switch  agent-1           # move to FUSE, to rename a directory that comes from the base
tsrc ws hold    agent-1 --detach --cpu 400% --memory 6G   # keep it mounted for host processes, within one budget:
                                  # prints <pid>, /proc/<pid>/root/tmp/tsrc-work
tsrc ws exec    agent-1 -- cargo test   # inside the held workspace and its budget, with its [env]; heavy commands
                                  # ([admission] in tsrc.toml, or --heavy) first wait for a slot and free memory
tsrc ws list                      # branch, commits ahead, changed files, holder, layers fresh or stale (--json)
tsrc ws status  agent-1           # the same for one workspace, with its changed paths
tsrc ws destroy agent-1           # refused while held
tsrc ws stop    agent-1           # stop its holder
tsrc ws gc      --keep 4          # unused snapshots, dead holders, leftovers; least recently used warm builds

# In any checkout (workspace, Git worktree, clone): lock, rebase, verify, move main
tsrc integrate    # exit 1 with instructions on a conflict or a failing verification
tsrc log -n 20    # what every integration did: one JSON line each, shared by every checkout
```

Exit codes: `ws run` and `ws exec` return their command's code (128 + N when signal N killed it, 127 when it does
not exist); `integrate` and `refresh` return 1 when the agent must act; 2 is a usage error; tsrc's own failures
return 125.

`tsrc.toml`, at the root of the repository, tells `tsrc` what to do. `tsrc integrate` reads `[verify]` and `[merge]`
from the target branch, so an agent's commits cannot weaken the checks its work must pass (only an explicit
`--config` overrides them), and it refuses a checkout with uncommitted or untracked files, so what is verified is
what lands (ignored files, such as build outputs, stay out of that check). For a repository that does not commit one,
`~/.config/tsrc/<repo>.toml` (`<repo>`: the last part of its `origin` URL) plays its part; `tsrc --config <file>` or
`TSRC_CONFIG` overrides both.

```toml
[integrate]
target = "main"                     # the branch agents integrate into

[verify]
command = "cargo test -q"           # must pass after the rebase, or the agent gets the output
timeout = "30m"                     # killed with everything it started after that (default)

[merge]
union = ["CHANGELOG.md"]            # keep both sides of a conflict; never for source code
drivers = { "*.rs" = "mergiraf merge --git %O %A %B -s %S -x %X -y %Y -p %P" }   # any Git merge driver

[[build.layer]]                     # a build output warmed once, shared read-only under every workspace
dir = "target"
warm = "cargo test --no-run"
key = ["Cargo.lock", "rust-toolchain.toml"]   # redo the warm build only when these change

[env]                               # per workspace, in run and exec: ${ws} is its name, ${ws_index} a small integer
DATABASE_URL = "postgres://localhost/app_test_${ws}"
REDIS_URL = "redis://localhost/${ws_index}"

[admission]                         # these wait for one of `slots` and for free memory before they start
heavy = ["cargo build", "cargo test", "jest"]
slots = 4                           # default: a quarter of the cores
min_available = "4G"                # default
```

Conformance with a normal checkout: 23/24 behaviours on overlayfs (renaming a directory from the base needs
`tsrc ws switch`), 23/24 on FUSE (no `O_TMPFILE`). See [bench 0007](docs/benchmarks/0007-conformance.md).

## Everything we measured

All on one Linux machine with 16 cores, without disturbing other work (lowest priority, CPU caps). Real agents are
Claude Code (Sonnet) run headless with a tool allowlist; the other benchmarks replay the real history of
[Tomorrow Code](https://github.com/tomorrow-dev/tomorrow-code).

| Finding | Result | Note |
|---------|--------|------|
| **Real agents, real build** | Tomorrow Source workspaces: 4.2 min against 31.0 min for Git worktrees with a warm sccache, 16/16 tasks in both, −9% cost, −69% disk | [0012](docs/benchmarks/0012-real-agents-build.md) |
| Warm layers beyond Rust | One agent cycle over a warm layer: fmt (C++) 135 s → 9.8 s, ky (npm) 18.3 s → 4.2 s and 178 MB → 2 MB | [0015](docs/benchmarks/0015-warm-layers-beyond-rust.md) |
| pnpm in a warm layer | Install over the warm layer with a shared store: 0.54 s and 2 MB; agent cycle 42 s → 3.1 s | [0016](docs/benchmarks/0016-pnpm-warm-layer.md) |
| **The `tsrc` binary** | Reproduces the prototype on fd: 3.7 min, 8/8, $1.18 with `tsrc ws` and `tsrc integrate` | [0014](docs/benchmarks/0014-tsrc-binary.md) |
| **Real agents, large workspace** | Tomorrow Code, 2 agents: 10.4 min against 18.5 min, 8/8 in both, +4% cost, −84% disk; 4 agents in worktrees ran out of memory | [0013](docs/benchmarks/0013-real-agents-large-workspace.md) |
| **Real agents, no build** | Plain worktrees with `merge=union` match Tomorrow Source; on such repositories, workspaces bring nothing | [0011](docs/benchmarks/0011-real-agents-sync-union.md) |
| **A central merge queue loses** | Sending conflicts to a new agent session: 7/8 tasks in 13 sessions against 8/8 in 8 for agents that integrate themselves. The design dropped it | [0010](docs/benchmarks/0010-real-agents.md) |
| A workspace is almost free | 2 to 110 ms and 4 KB instead of 0.3 to 2.3 s and 29 MB for a Git worktree | [0001](docs/benchmarks/0001-fuse-vs-worktrees.md) |
| Layered build artifacts | 3 agents rebuild their own change in 24 s, 26 s of CPU and 20 MB in total, against 146 s, 550 s and 1,080 MB with a build directory each | [0006](docs/benchmarks/0006-layered-build-artifacts.md) |
| Caches need one path | A shared build directory uses 4× less CPU and rebuilds in 0.8 s, if every agent sees the same path | [0004](docs/benchmarks/0004-cache-build.md) |
| Following `main` pays off | Every task lands (16/16 instead of 14/16) and wasted attempts drop by about 40% | [0008](docs/benchmarks/0008-stale-bases.md) |
| Agents share a machine fairly | Per-agent cgroups cost nothing and cut the p95 build latency by a third at 8 agents; a building agent needs about 1 core and 0.5 GB | [0009](docs/benchmarks/0009-density.md) |
| A workspace behaves like a normal checkout | 23 of 24 filesystem behaviours identical (locks, mmap, SQLite WAL, inotify, sockets, hard links, xattrs, Git); renaming a base directory switches the workspace to FUSE, then `git mv` works | [0007](docs/benchmarks/0007-conformance.md) |
| Any ecosystem | TypeScript (npm, pnpm, Bun), Go, C, C++, Python, PHP, Zig and Perl behave as in a normal checkout; build artifacts never leak into changes | [0005](docs/benchmarks/0005-ecosystems.md) |
| Verification batching (simulated agents) | Adaptive batches merge 2.2× more changes per minute than one-by-one verification | [0002](docs/benchmarks/0002-simulation.md), [0003](docs/benchmarks/0003-real-verification.md) |

## What is still open

- **A large project at 4+ agents and workspace-wide verification.** Bench 0013 measured 2 agents and one crate.
- **Smarter merges.** Union merges duplicate code in Rust; both setups paid for it with "Fix merge" commits.
  `tsrc.toml` now accepts any merge driver; measuring a syntax-aware one (mergiraf) is next.
- **Density with real agents.** How many agents fit on one machine when they mostly wait on the model.
- **The daemon:** `tsrc ws` and `tsrc integrate` exist; per-agent cgroups, warm-build management, crash recovery
  and the MCP server come next, then the native option in Tomorrow Code (ADR 0003, point 7).

The full list is in the [roadmap](docs/backlog.md).

## Reproduce the benchmarks

Linux with unprivileged user namespaces, Git, Python 3, Rust and `fusermount3`. Every script runs at the lowest CPU
and I/O priority and works on copies under `/tmp`, never on the repository you point it at. Real-agent benchmarks run
Claude Code through your subscription (`TSRC_AGENT_CMD`, default `claude`), never with bypassed permissions.

```sh
# Real agents, real build (bench 0012)
python3 bench/real_agents_build.py --mode git-sccache --agents 4 --tasks 8 --out results.jsonl
python3 bench/real_agents_build.py --mode ws-layers   --agents 4 --tasks 8 --out results.jsonl

# Real agents, no build (benches 0010 and 0011)
python3 bench/real_agents.py --mode git-union --agents 4 --tasks 8 --out results.jsonl

# Workspaces, builds, ecosystems, conformance
bench/ws.sh create <repo.git> <sha> <snapshot> <workspace>
bench/build-layers.sh 3 tmrw-core
bench/polyglot.sh
bench/conformance.sh
```

Every script is described in [bench/README.md](bench/README.md).

## Repository layout

```
crates/tsrc-ws/         Workspaces: user namespaces, overlay mounts, build layers
crates/tsrc-integrate/  Self-integration: lock, rebase, verification from tsrc.toml, move the target branch
crates/tsrc-cli/        The tsrc command (tsrc ws ..., tsrc integrate, tsrc log)
bench/                  Prototypes and benchmark scripts (ws.sh, tsrc-fs, real_agents*.py, sim.py, …)
bench/results/          Raw results behind each benchmark note
docs/benchmarks/        One note per benchmark: setup, numbers, findings, limits
docs/adr/      Architecture decisions: 0003 is current, 0001 and 0002 are kept for history
docs/spec/              tomorrow-trace, the provenance format for agent changes
docs/backlog.md         Roadmap
scripts/check.sh        Every check, in one command
```

See [CONTRIBUTING.md](CONTRIBUTING.md) to run the checks and add a benchmark, and the
[documentation index](docs/README.md) for every note.

## Tomorrow Code and Tomorrow Skills

[Tomorrow Code](https://github.com/tomorrow-dev/tomorrow-code) is the coding agent that runs on your own machine and
keeps working while you sleep. Tomorrow Source is meant to become its native way of running many agents on one
repository. [Tomorrow Skills](https://github.com/tomorrow-dev/tomorrow-skills) gives those agents the discipline of a
senior engineering team.

## License

Tomorrow Source is licensed under the [Apache License, Version 2.0](LICENSE).

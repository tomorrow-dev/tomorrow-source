---
id: 0003
title: Lightweight workspaces with shared warm builds, and agents that integrate their own work
status: proposed
supersedes: "0002 (merge queue first, central integration)"
---

## Context

ADR 0002 put a central merge queue at the heart of the design. Measurements with real agents overturned it:

- **Bench 0010:** a queue that sends conflicts back to new agent sessions loses to plain Git worktrees (7/8 tasks,
  13 sessions against 8/8 and 8), because a new session costs far more than resolving the conflict where the context
  lives.
- **Bench 0011:** once agents sync in their own session and additive conflicts are union-merged, the queue matches
  plain Git, but plain Git worktrees given `merge=union` do as well. On a repository with no build, workspaces bring
  nothing.
- **Bench 0012:** on a repository with a real build, the same self-integration with tomorrow-source workspaces and a
  shared warm build is 7.4× faster than Git worktrees with a warm sccache, for 9% less cost and 69% less disk.

Earlier benchmarks hold: workspaces cost milliseconds and kilobytes (0001), layered build artifacts rebuild only what
changed (0006), per-agent cgroups keep agents fair (0009), following `main` saves wasted attempts (0008), and a
workspace behaves like a normal checkout across ten ecosystems and 23 of 24 filesystem behaviours (0005, 0007).

## Decision

tomorrow-source is a per-machine daemon that gives each agent a workspace and gets out of the way of integration.

1. **Workspaces** (`tsrc-ws`): overlayfs in a user namespace over a shared snapshot of `main`, mounted at the same path
   for every agent, run as the real user, with a real `.git` sharing the object store. A directory rename from the
   base switches the workspace to the FUSE backend (`ws.sh switch`).
2. **Shared warm builds:** build outputs (`target/`, `node_modules/`, `build/`, `.venv/`…) are overlay layers over one
   warm output built once per base; each agent writes only its own layer.
3. **Self-integration:** the agent integrates its own work in its own session: rebase on `main`, resolve conflicts,
   run the declared verification, move `main` forward under a lock. The daemon provides the command (`tsrc
   integrate`) and the lock; it does not take conflicts away from the agent.
4. **Merging help:** union merges for files declared additive in `tsrc.toml`; a syntax-aware merge for source code is
   the next step, because union merges break Rust.
5. **Per-agent limits and freshness:** a cgroup per agent (CPU, memory), and the workspace base follows `main` while
   the agent works when `main` did not touch its files.
6. **No central merge queue by default.** A queue that verifies combinations stays possible as an option for
   repositories whose verification is too slow to run under a lock.
7. **Native in Tomorrow Code, on by default, never required.** Tomorrow Code depends on the crates (`tsrc-ws`,
   `tsrc-integrate`) at a pinned version, behind a workspace-provider interface next to Git worktrees. At startup it
   probes a test mount: where unprivileged user namespaces and overlayfs work, workspaces are used; elsewhere (macOS,
   Windows, AppArmor-restricted Ubuntu, containers, CI) it falls back silently to worktrees. `tsrc integrate` needs
   only Git and is used everywhere. Preconditions: the large-project measurement with real agents, crash recovery,
   base refresh, and a stable API.

Git stays the format and GitHub the destination; the native store and multi-machine scaling of ADR 0002 remain later
work.

## Alternatives considered

- **Central merge queue (ADR 0002):** measured worse with real agents (bench 0010) and no better once fixed (0011).
- **Plain Git worktrees with `merge=union`:** as good on repositories without a build (0011), 7.4× slower with one
  (0012).
- **Worktrees with a shared sccache:** sccache keys depend on paths, so different worktrees reuse little (23% in 0012).

## Consequences

- The build of the daemon starts with `tsrc-ws` and `tsrc integrate`, not with a queue.
- Union merges need an explicit per-file declaration; Rust and other languages need a syntax-aware merge.
- The headline number comes from one medium Rust project; a large workspace (tens of crates) must be measured before
  claiming more.

---
id: 0002
title: A layered daemon, Scion-style — merge queue first, overlayfs by default, Git as the first storage
status: superseded-in-part by 0003
supersedes: "0001 (jj-lib storage, FUSE at the core of the system, build order)"
---

## Context

Benchmarks 0001 and 0002 (`docs/benchmarks/`) show:
- **Throughput is limited by the merge queue.** Batches of 4 give +50 to 90 % merges per minute,
  while doubling the number of agents gains nothing.
- **overlayfs (user namespace, `volatile` option) does as well as tsrc-fs (FUSE).** Both cost 4 to
  15 times less to manage than Git worktrees.
- **A daemon that sees writes** is still needed to detect conflicts early, fill in provenance as
  work happens and enforce per-directory permissions. This is the Scion model.

## Decision

`tomorrow-source` is one daemon per machine, in Rust, organised in pluggable layers.

| Crate | Role | Initial implementation | Later |
|-------|------|-------------------------|-----------|
| `tsrc-store` | objects, changesets, refs | Git objects (`gix`) behind a trait | native content-addressed storage, with operation log |
| `tsrc-ws` | agent workspaces | overlayfs (user namespace, `volatile`) and shared incremental snapshot | tsrc-fs (FUSE) as an option, behind the same trait |
| `tsrc-queue` | merge queue | adaptive batches, bisection, verification limited to touched packages | speculative merging |
| `tsrc-daemon` | orchestration, log, MCP, `tsrc` CLI | one machine | daemon per node, shared cache, central server |

- **Operation log from the start.** Each operation (workspace creation or deletion, submission,
  merge) is written to disk before it runs and replayed on restart. It is also the seed of the
  native storage.
- **Changeset:** a commit on the agent's base. For layered modes, only modified files are hashed.
  Merging is a 3-way merge (cherry-pick).
- **Verification:** `tsrc.toml` in the repository declares the verification command and the rule
  that maps modified files to the scope to verify. Cargo is detected automatically.
- **Git only stays at the boundary** in the end: import and export to GitHub.

**Build order:**
1. `tsrc-queue`
2. `tsrc-ws` (overlayfs)
3. `tsrc-daemon` (log, CLI)
4. MCP and `tomorrow-trace`
5. tsrc-fs as an option (early conflict detection)
6. native storage
7. several machines

**Renaming a base directory (bench 0007):** in unprivileged overlayfs, the kernel forbids
`redirect_dir`, so `git mv dir` fails (`EXDEV`). Decision: **hybrid**. Workspaces stay on overlayfs
by default; a workspace that needs this rename switches to tsrc-fs (FUSE), which handles it. We first
measure how many real tasks rename a directory. A privileged daemon (`redirect_dir=on`) remains
possible for installations that accept a root component.

**Any kind of project:** the core depends on no language.
- Workspaces work at file level.
- The changeset follows `.gitignore`: build artifacts are never part of it.
- Verification runs the command declared in `tsrc.toml`; by default, it covers the whole project.
- Per-ecosystem adapters (Cargo, Go, pnpm/npm/yarn workspaces, then Composer, CMake, MSBuild…) are
  only optimisations: automatically computed verification scope and shared caches (sccache/ccache,
  `GOCACHE`, pnpm store, Composer cache, NuGet).
- **Universal by design, with no language exception.** tomorrow-source only knows POSIX files, a
  declared command and Git. Compatibility is guaranteed by **tool behaviour**, not by language. A
  conformance suite, run inside a workspace, covers:
  - the presence of a `.git` in the workspace;
  - hard links and atomic rename;
  - file watching (inotify/fanotify);
  - locks, mmap, sockets and FIFOs;
  - absolute paths (workspace mounted at a fixed path, `/work`);
  - the real user rather than root in the namespace;
  - xattrs, ACLs and permissions;
  - large files and Git LFS.

  Open source multi-language repositories only serve as practical confirmation.

**Scope and integrations:**
- **tomorrow-code:** no integration for now, so as not to delay that product. Once tomorrow-source
  has proven itself, it will become a native option of tomorrow-code (replacing `tmrw-worktree`).
- **GitHub:** the queue verifies then pushes directly to `main`. For protected repositories, an
  option opens one PR per batch instead, with provenance in the description.
- **Human review:** after merging, grouped by task, with undo through the operation log. Directories
  declared sensitive in `tsrc.toml` require approval before merging.

## Alternatives considered

- **FUSE as the only workspace mode:** no faster than overlayfs, and more code. Kept as an option.
- **jj-lib:** the measurements show no need for it, and its API is not stable.
- **Native storage from the start:** more code before delivering value; Git is enough as long as it
  is not the limiting factor.
- **Fixed batches:** simpler, but poorly suited when the failure rate varies.
- **Speculative merging from the start:** the fastest, but needs too much CPU for the single-machine
  target.

## Consequences

- Linux only (user namespaces, overlayfs).
- The workspace interface must offer the same guarantees (layer = changeset, deletions included) on
  overlayfs and FUSE: the `bench/fs-test.sh` test will be generalised to both modes.
- Next validation: the simulation with real verification (`cargo check`) and 8 agents, at minimum
  priority, comparing fixed and adaptive batches.

## Amendment after bench 0010 (real agents)

With real agents on tasks that all touch the same files, the merge queue as designed lost to plain Git worktrees:
every conflict it found was sent back to a new agent session, which costs far more than the agent resolving it in
the session that wrote the change. The integration model changes:

- **The agent syncs before submitting** (`tsrc sync`): its base moves to the current `main`, its commits are
  replayed, and any conflict is handed to it in its own session. It then runs the tests and submits.
- **Additive conflicts are merged without an agent** (union of both sides' additions to the same list or file).
- **The queue skips re-running the tests** when a change was tested on the exact `main` it lands on; it verifies
  combinations, and bisects when a combination fails.
- **A new session is the last resort**, not the default answer to a conflict.

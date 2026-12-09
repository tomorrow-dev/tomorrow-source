---
id: 0001
title: tomorrow-source — take Git out of the agents' critical path (daemon + FUSE + jj-lib, tomorrow-trace protocol)
status: superseded-in-part by 0002
---

## Context

Goal: make coding agents that work at the same time as productive as possible by removing the weight
of Git. Git was designed for humans who make few commits on full local copies. With N agents, each
agent has to do its own checkout, its own build, its own rebase and handle its own conflicts, and the
cost grows roughly as N times the size of the repository.

Scion (Anthropic, Oct. 2026) tackles this problem on the server side for a giant monorepo, but it is
not published. Jujutsu (jj-lib, Rust, Apache-2.0) brings a suitable model: stable change IDs,
conflicts recorded in changes, an operation log and pluggable storage. No open source tool covers
multi-agent orchestration or provenance.

**Main metric:** number of verified and merged changesets per hour and per repository.
**Secondary metrics:**
- time to create a workspace;
- share of agent work lost to conflicts or rejections;
- CPU and disk cost per agent.

## Decision

`tomorrow-source` is a daemon and a CLI in Rust, released under Apache-2.0. The repository stays
private until milestone 1.

1. **Agents do not see Git.** The daemon gives each agent a FUSE file system:
   - files are loaded on read, from a shared snapshot;
   - each agent has its own write layer;
   - a workspace is created in a few milliseconds.

   Writes build the changeset as they happen. There is no `add`, `commit` or `checkout` on the
   agent side.
2. **The VCS model comes from jj-lib, isolated behind a trait**, with a pinned version.
   - At milestone 1, storage stays Git.
   - Later, a native storage (content addressed by hash, append-only log) will replace Git.
   - Git only stays at the boundary: sync with GitHub at publish time.
3. **Early conflict detection.** The daemon sees overlapping writes between agents live (same file,
   same symbol). It warns the agents involved or puts one of them on hold before the work diverges.
4. **Merge queue in the daemon.**
   - In-memory rebase.
   - The project's verification command is rerun on the rebased result, in batches, with bisection
     on failure.
   - A recorded conflict is sent back to the original agent with context; a human only steps in
     after N failures.
5. **Builds:** a shared, content-addressed cache (sccache and action cache). An agent only recompiles
   what its diff touches.
6. **Provenance (`tomorrow-trace` protocol, `docs/spec/tomorrow-trace.md`):**
   - each changeset carries its task, agent, model, prompt and checks, with a per-hunk attribution
     for mixed human and agent changesets;
   - optional signature in v0 (SSH key);
   - transcripts stay local and are only referenced by their hash;
   - the daemon fills in this data itself, since every write goes through it.
7. **Review** grouped by task, from the traces.
8. **Interface:** an MCP server, independent of the agent used, and a `tsrc` CLI for humans and
   scripts. Conflict alerts are pushed over MCP. A native integration in tomorrow-code will come
   later.
9. **Scope:** the daemon accepts tasks but does not dispatch them. It exposes "hot" areas (where
   several agents write) so that an external scheduler can avoid them.
10. **Overlaps:** detection at file level at milestone 1, then at symbol level (tree-sitter).

**Milestone 1 (Linux, one dev machine):**
- 50 tomorrow-code agents on the tomorrow-code repository;
- a workspace created in under one second;
- verified automatic merges;
- queryable provenance;
- the main metric measured and compared with 50 Git worktrees.

**Target:** more than 1000 agents spread over several machines, with one daemon per node, a regional
cache and an authoritative server, on the Scion model. The architecture must allow this without a
rewrite.

## Alternatives considered

- **Git worktrees with a script around them:** history is shared, but there are still N checkouts,
  N builds, and conflicts found too late. This is the baseline to beat.
- **overlayfs instead of FUSE:** simpler, but no fine-grained view of writes, so neither early
  detection nor automatic provenance.
- **File API without a file system:** very light, but the shell and builds do not see the code.
- **New full VCS on gix:** months to rebuild jj's model. Native storage behind jj-lib brings the same
  gain without that cost.
- **jj extension only:** does not solve the weight of checkouts and builds.
- **Distributed from the start:** premature before measuring on a single machine.

## Consequences

- The daemon becomes a single point of failure for agents: the operation log must allow recovery
  after a crash.
- FUSE ties milestone 1 to Linux; macOS (FSKit or macFUSE) is postponed.
- The jj-lib API is not stable: the trait and the pinned version absorb the changes.
- FUSE performance under heavy builds must be measured from the start (benchmark prototype before
  everything else).

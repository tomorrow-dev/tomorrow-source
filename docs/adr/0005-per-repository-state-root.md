---
id: 0005
title: Workspaces, snapshots and holders live under a per-repository state root
status: accepted
---

## Context

`tsrc ws` keeps no state of its own: the caller passes every path (repository, snapshot, workspace directory, warm
cache) and gets back a holder pid that changes at every `hold`. Hosts driving several agents on a real project (a Rust
and Expo monorepo, 2026-12-14) each rebuilt the same bookkeeping around it: a wrapper that creates and holds a
workspace, a pid copied into every agent brief, a loop over pids to know which branch each workspace is on, and no way
to tell which snapshots are still used (15 `snap-*` left behind, disk at 89%). Named workspaces, `list`, a detached
`hold` and a garbage collector of snapshots all need tsrc to know where its workspaces are.

## Decision

Each repository has a state root, `<git-common-dir>/tsrc/`, next to the operation log that `tsrc integrate` already
writes there:

```text
<git-common-dir>/tsrc/
  workspaces/<name>/     one workspace (the directory `tsrc ws create` makes today)
  snapshots/<sha>/       snapshots, shared by the workspaces on that commit and never written once made
  holders/<name>         pid of the live holder of <name>, which keeps the file locked
  warm/                  warm builds (`tsrc ws warm`)
  paths                  workspaces created by path (and warm-build seeds), so `gc` and the branch check see them
  state.lock             taken by creations, index allocation and `gc`
```

A workspace name is `[a-z0-9][a-z0-9._-]*`. Commands accept either a name, resolved under the state root of the
repository of the current directory (or `--repo`), or an explicit path as today: an argument with a `/` is a path.
`exec` accepts a name or a pid. A holder keeps an exclusive `flock` on its file, as `tsrc integrate` does on its
lock: the kernel releases it when the holder dies, so a file that can be locked belongs to a dead holder and a reused
pid is never mistaken for it.

Rejected:

- A registry under `XDG_RUNTIME_DIR`: lost at reboot while the workspaces survive, and it only knows the snapshots
  that were registered.
- One global root (`~/.local/state/tsrc`): names would have to be qualified by repository, and the snapshots of a
  repository could land on another filesystem than its objects.

## Consequences

- `list`, `status`, `gc` of snapshots and holders, and the `${ws}` / `${ws_index}` environment templates read the
  state root and need no host bookkeeping.
- The state root lives inside the Git directory: deleting a clone deletes its workspaces, and a bare mirror shared by
  several users shares its workspaces too.
- Explicit paths stay supported for existing hosts (Tomorrow Code, the benches); a workspace created by path has no
  name and is not in `list`, but it is recorded in `paths`, so `gc` keeps its snapshot and no other workspace can
  check out its branch.
- Each mount records what it uses in `<ws>/mounts/<pid>`; `gc` keeps the snapshot and warm builds of every live
  mount, whatever later mounts of the same workspace use.

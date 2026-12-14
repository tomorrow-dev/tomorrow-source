# Integrating Tomorrow Source in Tomorrow Code

Status: ready to start, for the owners of Tomorrow Code. Decision: [ADR 0003](../adr/0003-workspaces-and-self-integration.md),
point 7 (on by default where the machine allows it, silent fallback to Git worktrees, `tsrc integrate` everywhere).

## Where it plugs in

`crates/tmrw-worktree` makes every worktree of the harness (`isolation: "worktree"`, `EnterWorktree`,
`--worktree`, the warm pool). Its `Worktrees::create(Request) -> Made` and `Worktrees::remove` are the seam: a
workspace provider next to the Git one, chosen once at startup.

| Tomorrow Code today | With Tomorrow Source |
|---------------------|----------------------|
| `git worktree add -b <branch>` under `.claude/worktrees/` | `tsrc ws create <name> <base> --branch <branch>` (resumes the branch if it exists) |
| Warm pool: `pool-<n>` places keep `target/`, `node_modules/` | `tsrc ws warm` builds the layers of `tsrc.toml` once, keyed by lockfiles; every workspace mounts them |
| Remove: `git worktree remove` | `tsrc ws destroy <name>` (refused while held) |
| `git worktree list` | `tsrc ws list --json`: branch, commits ahead, changed files, holder, layers fresh or stale |
| Overlaps between active worktrees | unchanged (Git), plus `tsrc ws refresh` to follow `main` when nothing overlaps |
| Merging back | the agent runs `tsrc integrate` (lock, rebase, verify, move `main`) |

## The one real difference: where files live

A Git worktree is a directory every process sees. A `tsrc` workspace is mounted in its own mount namespace, at the
same path for every agent (`/tmp/tsrc-work`), which is what makes build caches shareable. Tomorrow Code's file tools
run in its own process, outside that namespace. Measured on 2026-12-09:

- **Files: works.** While a process holds the workspace mounted, `/proc/<pid>/root/tmp/tsrc-work` is the workspace,
  readable and writable from the host by the same user; writes land in the agent's layer with the user's ownership.
  `Made.path` can be that path.
- **Commands: `tsrc ws exec`.** Shell commands must run inside the namespace to get the shared path. `nsenter`
  into the process that `tsrc ws run` leaves running is refused (it sits in a nested user namespace that does not own
  the mount namespace), so `tsrc ws hold <name> --detach` leaves a process in the outer namespaces and prints its pid
  and the host path; `tsrc ws exec <name> -- cmd` finds that holder by name, enters its namespaces and drops to the
  real user. The pid changes at every `hold`; the name does not, so agent instructions never carry a pid. Verified: a write from the host is
  seen by `git status` inside, and a file written inside appears on the host, owned by the user.

So the provider is: `create <name> --branch <b>` → `hold <name> --detach` (path = `/proc/<pid>/root/tmp/tsrc-work`)
→ Bash tool through `tsrc ws exec <name>` → `integrate` → `tsrc ws stop <name>` → `destroy <name>`.

Named workspaces live in the repository's state root, `<git-common-dir>/tsrc/`
([ADR 0005](../adr/0005-per-repository-state-root.md)); explicit paths still work in every command. `hold`
and `run` warn on stderr when a layer was warmed for other lockfiles than the workspace's base.

Resources and isolation, so agent instructions carry none of it:

- **One budget per workspace**: `hold --cpu 400% --memory 6G` puts the holder in a systemd user slice with those
  limits, and every `exec` into the workspace runs in a scope of that slice, so an agent's parallel builds share
  them. Over the memory limit, the kernel kills the agent's process, not the machine's.
- **Admission**: an `exec` whose command line contains a pattern of `[admission] heavy` in `tsrc.toml` (or that has
  `--heavy`) waits for one of `slots` machine-wide slots and for `min_available` memory, and says so once on stderr.
- **Environment**: `[env]` in `tsrc.toml` sets variables in every `run` and `exec`; `${ws}` and `${ws_index}` give
  each workspace its own test database, Redis index or test cache.

## Renaming a directory from the base

On overlayfs, `mv dir` works (coreutils copies when `rename` returns `EXDEV`), and so does renaming a directory the
agent created. `git mv dir` and a bare `rename(2)` on a directory that comes from the base fail with "Invalid
cross-device link". When a command's output has that error: `tsrc ws stop <name>`, `tsrc ws switch <name>` (the workspace
moves to FUSE with its changes), `tsrc ws hold <name> --detach` again, and rerun the command. FUSE is slower, so switch only then; the FUSE backend is experimental.

## Startup probe

Use workspaces only if a test mount succeeds: `tsrc ws create` on a tiny repository, then `tsrc ws run <ws> true`.
It fails on macOS and Windows, on Ubuntu with AppArmor's `apparmor_restrict_unprivileged_userns`, and in most
containers and CI runners; fall back to Git worktrees silently there. `tsrc integrate` needs only Git and is used in
both cases.

## Before shipping

1. A stable API: depend on the crates at a pinned tag (`v0.1.0` or later), not on the CLI output. Call `tsrc_ws::run_helper()` first in
   `main` (ADR 0004); `State::create` makes a workspace as `tsrc ws create` does; errors are typed
   (`tsrc_ws::Error`: `InUse`, `Held`, `BranchCheckedOut`, `NotAWorkspace`...), so a host matches variants, never
   messages. Exit codes of the CLI: the command's own (127 when it does not exist), 1 when the agent must act, 2 for a usage
   error, 125 when tsrc fails. `tsrc integrate` refuses a checkout with uncommitted or untracked files
   (`UNCOMMITTED CHANGES`): agents commit, then integrate.
2. The preconditions of ADR 0003, point 7: large-project measurement (bench 0013, done at 2 agents), crash recovery
   (atomic create, `gc`, flock and compare-and-swap in integrate), base refresh (done).

# Integrating Tomorrow Source in Tomorrow Code

Status: ready to start, for the owners of Tomorrow Code. Decision: [ADR 0003](../internal/adr/0003-workspaces-and-self-integration.md),
point 7 (on by default where the machine allows it, silent fallback to Git worktrees, `tsrc integrate` everywhere).

## Where it plugs in

`crates/tmrw-worktree` makes every worktree of the harness (`isolation: "worktree"`, `EnterWorktree`,
`--worktree`, the warm pool). Its `Worktrees::create(Request) -> Made` and `Worktrees::remove` are the seam: a
workspace provider next to the Git one, chosen once at startup.

| Tomorrow Code today | With Tomorrow Source |
|---------------------|----------------------|
| `git worktree add` under `.claude/worktrees/` | `tsrc ws create <git-dir> <base> <snapshot> <ws>` |
| Warm pool: `pool-<n>` places keep `target/`, `node_modules/` | `tsrc ws warm` builds the layers of `tsrc.toml` once, keyed by lockfiles; every workspace mounts them |
| Remove: `git worktree remove` | `tsrc ws destroy <ws>` |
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
  the mount namespace), so `tsrc ws hold <ws>` keeps a process in the outer namespaces and prints its pid and the
  host path; `tsrc ws exec <pid> -- cmd` enters them and drops to the real user. Verified: a write from the host is
  seen by `git status` inside, and a file written inside appears on the host, owned by the user.

So the provider is: `create` → `hold` (path = `/proc/<pid>/root/tmp/tsrc-work`) → Bash tool through `tsrc ws exec`
→ `integrate` → `destroy`.

## Renaming a directory from the base

On overlayfs, `mv dir` works (coreutils copies when `rename` returns `EXDEV`), and so does renaming a directory the
agent created. `git mv dir` and a bare `rename(2)` on a directory that comes from the base fail with "Invalid
cross-device link". When a command's output has that error: kill the holder, `tsrc ws switch <ws>` (the workspace
moves to FUSE with its changes), `tsrc ws hold` again, and rerun the command. FUSE is slower, so switch only then.

## Startup probe

Use workspaces only if a test mount succeeds: `tsrc ws create` on a tiny repository, then `tsrc ws run <ws> true`.
It fails on macOS and Windows, on Ubuntu with AppArmor's `apparmor_restrict_unprivileged_userns`, and in most
containers and CI runners; fall back to Git worktrees silently there. `tsrc integrate` needs only Git and is used in
both cases.

## Before shipping

1. A stable API: depend on the crates at a pinned tag, not on the CLI output.
2. The preconditions of ADR 0003, point 7: large-project measurement (bench 0013, done at 2 agents), crash recovery
   (atomic create, `gc`, flock and compare-and-swap in integrate), base refresh (done).

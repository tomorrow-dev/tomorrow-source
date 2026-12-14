# Changelog

All notable changes to this project are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project will follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Before 1.0, a minor version may break the crates' API
and the CLI; the changelog says how.

## [Unreleased]

## [0.1.0] - 2026-12-14

The first release: a research preview. Workspaces for coding agents on Linux, warm build layers, self-integration,
and the benchmarks behind them. Static Linux x86_64 binaries of `tsrc` and `tsrc-fs` are attached to the release.

### Added

- Architecture: a layered daemon with overlayfs workspaces, an adaptive merge queue and Git as the first store
  (ADR 0002), replacing parts of ADR 0001.
- tomorrow-trace, a draft provenance format for changes made by coding agents.
- Benchmarks 0001 to 0012: workspaces against Git worktrees, end-to-end simulation, real verification, shared build
  caches, ecosystems, layered build artifacts, a behaviour-based conformance suite, stale bases, density with
  per-agent limits, real agents against plain Git worktrees, and real agents on a project with a real build:
  Tomorrow Source workspaces are 7.4× faster than Git worktrees with sccache (bench 0012).
- ADR 0003: lightweight workspaces with shared warm builds, and agents that integrate their own work; it replaces the
  central merge queue of ADR 0002.
- `tsrc ws create|run|destroy`: the first Rust implementation of workspaces (crate `tsrc-ws`), at parity
  with `ws.sh` on overlayfs: same layout, build layers, 23/24 on the conformance suite.
- `tsrc integrate` (crate `tsrc-integrate`): an agent integrates its own work under a lock shared by every checkout,
  rebases, runs the verification declared in `tsrc.toml`, and moves the target branch; conflicts and failing
  verifications go back to the agent. Works in any Git checkout.
- `tsrc ws switch`: the Rust version of `ws.sh switch`; `TSRC_BACKEND=fuse bench/conformance.sh` runs the suite
  on FUSE.
- `tsrc ws refresh`: move a workspace onto a newer commit, keeping uncommitted and staged work, unless the agent
  touched a changed file or has commits of its own.
- tsrc-fs: FIFOs, sockets, hard links (one inode for both names), user xattrs, and the right file type in
  directory listings; FUSE conformance goes from 18/24 to 23/24.
- `tsrc.toml` `[merge.drivers]`: a merge driver per file pattern during `tsrc integrate`, for syntax-aware merges
  of source code (mergiraf, for example).
- Bench 0013: real agents on Tomorrow Code (19 crates), 2 agents: workspaces 1.8× faster than Git worktrees with
  sccache, −84% disk; 4 agents in worktrees ran out of memory.
- `tsrc ws warm`: warm builds declared in `tsrc.toml` (`[[build.layer]]`), built once in a throwaway workspace and
  reused while their key files (lockfiles, toolchain) do not change; `tsrc-config` crate for `tsrc.toml`.
- `tsrc ws run --cpu --memory`: per-agent limits in a transient systemd user scope (cgroup v2, no root); an agent
  over its memory limit loses its own processes, not the machine.
- `tsrc ws gc`: removes the leftovers of interrupted warm builds and keeps the most recently used warm builds.
- `tsrc ws create` is atomic: built aside and renamed, an interrupted creation never blocks the next one.
- `tsrc ws hold` and `tsrc ws exec`: a host process reaches a workspace through `/proc/<pid>/root` and runs
  commands inside it; the seam for Tomorrow Code ([integration guide](docs/integration/tomorrow-code.md)).
- Bench 0014: the `tsrc` binary reproduces the prototype on fd (3.7 min, 8/8).
- Bench 0015: warm layers beyond Rust (npm `node_modules`, CMake build directories): one agent cycle on fmt goes
  from 135 s to 9.8 s.
- `tsrc log`: the operation log, one JSON line per `tsrc integrate` (checkout, head, outcome), in the common git
  dir.
- `ws.sh switch`: move a workspace from overlayfs to tsrc-fs, keeping its changes, to rename directories from
  the base.
- Prototypes: `tsrc-fs` (FUSE workspace), `ws.sh` (universal workspace), `sim.py` (agents and merge queue).
- Bench 0016 and shared package stores: pnpm, Bun and uv keep one global store for every workspace and warm
  build, so `pnpm install --frozen-lockfile` over a warm `node_modules` writes 2 MB in 0.54 s.
- `Workspace::command` and `Workspace::destroy_command` (ADR 0004): a multi-threaded host runs and destroys
  workspaces through a re-executed helper, without `unsafe`.
- Guessed build layers: without `tsrc.toml`, `tsrc ws warm` declares a layer for each recognised lockfile.
- ADR 0005: workspaces, snapshots and holders will live under a per-repository state root.
- Named workspaces (ADR 0005): `tsrc ws create agent-1` keeps the workspace, its snapshot and its holder under
  `<git-common-dir>/tsrc/`; every `tsrc ws` command takes a name or a path, and `--repo` picks the repository.
- `tsrc ws create --branch`: creates the branch on the commit or resumes it; refused when another workspace or
  worktree has it checked out.
- `tsrc ws hold --detach` returns once the workspace is mounted, and `tsrc ws exec <name>` finds its live holder.
- `tsrc ws list` and `tsrc ws status` (`--json`): branch, commits ahead, changed files, holder, and whether each build
  layer is fresh; `run` and `hold` warn when a layer was warmed for other lockfiles.

- `tsrc ws hold --cpu --memory`: one budget per workspace, in a systemd user slice shared by the holder and every
  `exec` into it.
- `[env]` in `tsrc.toml`: per-workspace variables in `run`, `exec` and `warm`, with `${ws}` and `${ws_index}`.
- `[admission]` in `tsrc.toml` and `tsrc ws exec --heavy`: heavy commands wait for a machine-wide slot and for free
  memory before they start.
- `tsrc ws gc` cleans the repository's state root: unused snapshots, leftovers of interrupted creations, files of
  dead holders; the warm-build cache becomes optional.
- Configuration outside the repository: `tsrc --config <file>` or `TSRC_CONFIG`, then the repository's `tsrc.toml`,
  then `~/.config/tsrc/<repo>.toml`.
- `scripts/check.sh` runs the CLI end to end (create, run, hold, exec, stop, destroy, `--config`, warm layers,
  admission, a memory budget; skipped with a message without user namespaces or systemd) and the conformance suite
  on overlayfs and FUSE, failing on any difference other than the known ones.
### Changed

- The crates' API, before hosts pin it: typed errors (`tsrc_ws::Error`, `tsrc_config::Error`,
  `tsrc_integrate::Error`); `#[non_exhaustive]` results and private fields with accessors; `run` and `exec` take the
  `[env]` variables (no more `run_env`, `exec_env`); `Workspace::command` too; `State::create` makes a workspace as
  the CLI does; `warm` runs through the helper instead of the `tsrc` binary; the configuration override is a
  parameter, not an environment variable read by the libraries; `resolve_commit` and `gc_warm_cache` are named for
  what they do; lock guards are newtypes; one JSON encoder (`serde_json`). `tsrc-ws` is split into modules.
- The CLI returns 125 when tsrc itself fails (was 2), the command's code otherwise, 128 + N for a signal.
- `tsrc ws warm [rev]` keeps warm builds and snapshots under the state root by default; `tsrc ws gc` cleans them.
- `tsrc ws stop <name>` stops a holder.
- `tsrc ws create <target> [rev] --repo <git-dir> --snapshot <dir>` replaces `tsrc ws create <repo> <rev> <snapshot>
  <dir>`, and `tsrc ws refresh <target> <rev>` takes the repository and snapshot from the workspace and the state
  root. `bench/ws.sh` keeps the prototype's arguments.
- `tsrc ws destroy` refuses a workspace that a live process holds.
- ADRs move from `docs/internal/adr/` to `docs/adr/`; the README gains an Install section.

### Fixed

- Every mount holds a shared lock on each warm build it uses, and `gc` removes only a build it can lock: a mounted
  build stays whichever repository, cache or directory `gc` runs from. `gc` also keeps the snapshot of an
  interrupted refresh, which the next `refresh` re-extracts if it is missing.
- A path workspace and a named one can no longer check out the same branch; `gc --cache` refuses a directory that is
  not a warm-build cache and removes only warm builds; `gc` keeps what every live mount uses, not only the last
  mount's layers.
- Snapshots and workspaces are moved aside before they are removed, so a crash never leaves a partial one under its
  name; `tsrc ws list` reports a broken entry, and `tsrc ws destroy` removes it.
- `tsrc ws refresh` cannot leave a half-moved workspace: it records its intent, moves the branch first, and the next
  `refresh` completes an interrupted one.
- `tsrc integrate` refuses a checkout with uncommitted or untracked files (`UNCOMMITTED CHANGES`, exit 1), which the
  verification would otherwise have seen while the target branch would not get them.
- Exit codes: 127 when the command does not exist, 125 for invalid `--cpu` or `--memory` and a missing systemd user
  manager (they came back as the command's code), 2 for a usage error.
- `tsrc ws hold --detach` no longer leaves the holder on the caller's stderr, which kept a caller reading the
  output to the end (`Command::output`) waiting forever; the holder's messages go to `holder.log` in the workspace.
- A workspace in use (`run`, `hold`, `exec`) cannot be destroyed, switched or refreshed underneath: mounts take a
  shared lock, changes an exclusive one. An interrupted `switch` is detected and must be run again.
- Two `create --branch` at once cannot attach the same branch; `State::create` checks and attaches under the state
  root's lock, and a failed creation leaves nothing behind.
- `gc` keeps warm builds mounted under a live workspace, works in a repository without a state root, and no longer
  mistakes a holder writing its pid for a dead one.
- Temporary directories are unique per thread, not only per process; FUSE servers are stopped on every error path.
- `TSRC_SCOPED` and `TSRC_ADMITTED` no longer reach agents' commands, where they disabled nested limits and admission.
- Admission never waits for more than half the machine's memory.
- `tsrc integrate` reads `[verify]` and `[merge]` from the target branch, so an agent cannot weaken its own checks;
  the verification has a timeout (`[verify] timeout`, default 30 minutes) and kills its whole process group; a
  target moved by a push during the integration is reported (`TARGET MOVED`) instead of a Git error.
- Build layer directories with `.` or `..` are refused.
- Snapshots are the commit's tree (`checkout-index`), not `git archive`'s export: files marked `export-ignore` or
  `export-subst` are no longer missing or rewritten, so agents no longer start on a dirty tree.
- `tsrc ws refresh` reads paths NUL-separated: overlaps on non-ASCII paths are found and their index entries stay
  right, and no command line holds every changed path. A workspace on a branch moves its branch instead of
  detaching, and the snapshot is named after the commit resolved once.
- `tsrc ws destroy`, `switch`, `refresh` and `status` refuse a directory that is not a workspace.
- Package stores and admission slots are per user (`~/.cache/tsrc`, `$XDG_RUNTIME_DIR/tsrc`), never a shared `/tmp`
  path another user could create first.
- `tsrc --help` describes `log` and `integrate` correctly.
- Commands in a workspace run without the host's rustc wrapper (sccache), whose server cannot see the workspace.
- Every mount (`run`, `hold`, `warm`) recreates a missing work directory.
- tsrc-fs: `rmdir` and `unlink` follow POSIX (`ENOTEMPTY`, `EISDIR`, `ENOTDIR`), so `git rm` no longer hides the
  rest of a directory, and a base directory removed then created again comes back empty.
- tsrc-fs: the server unmounts and exits when the process that started it dies, instead of keeping the mount and its
  namespace alive; a failed mount is reported on stderr instead of a panic.

[Unreleased]: https://github.com/tomorrow-dev/tomorrow-source/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/tomorrow-dev/tomorrow-source/releases/tag/v0.1.0

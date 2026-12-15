# Backlog

Reference: [ADR 0003](adr/0003-workspaces-and-self-integration.md). Rule for every test with real agents:
they run through a subscription via the agent's CLI, never through an API key.

## Next

### Agents run inside workspaces (seen 2026-12-15)

Seen first on a Rust and React monorepo: three Claude Code agents, each started with `tsrc ws exec <name> -- claude -p`
in a held workspace (`--memory 6G`), one removing a module from a large Rust crate. Half a day was lost to the items
below; none is covered by the conformance suite or the benches, which drive agents from the host.

28. **An out-of-memory command kills the whole session**: the `exec` scope keeps systemd's default `OOMPolicy=stop`,
    so when one `rustc` crosses the workspace budget systemd stops the scope and the agent with it (SIGTERM, exit 143).
    Seen four times in a row on one workspace, even with `CARGO_BUILD_JOBS=1`, before raising the budget by hand.
    Target: `OOMPolicy=continue` on `exec` and `run` scopes, so only the offending process dies and the agent reads
    the failure; and tsrc reports it (`tsrc: killed by the workspace memory budget (6G)`, from the unit's
    `memory.events` / result `oom-kill`) instead of a bare 143.
29. **Admission matches the whole command line**: `[admission] heavy` patterns are searched in every argument, so an
    agent whose prompt is passed as an argument and mentions `cargo test` is admitted as one heavy command: it waits
    for the single slot, then holds it for its whole session and serialises every other workspace. Workaround: prompt
    on stdin. Target: match the program and its leading arguments (`cargo build`, `pnpm test`), not free text, with
    `exec --light` to opt out.
30. **Admission does not reach agents' own commands**: it only applies to the command given to `tsrc ws exec`. An
    agent running inside the workspace starts `cargo` and `pnpm` itself, out of admission: slots and `min_available`
    protect nothing once agents live in workspaces, and only the slice's `MemoryMax` bounds them. Target: `exec` puts
    shims first on the workspace's `PATH` for the programs of `[admission] heavy`, which wait for a slot and memory,
    then exec the real binary (`TSRC_ADMITTED` already prevents nesting).
31. **Budget fixed for the life of a holder**: raising the memory of a held workspace takes
    `systemctl --user set-property --runtime tsrc_<name>_<hash>.slice MemoryMax=10G`, with the hashed slice name
    found by hand. Target: `tsrc ws budget <name> [--cpu] [--memory]` on a live holder, and the budget in `tsrc ws
    list`.
32. **Verification blind to layers**: `tsrc integrate` runs the whole `[verify]` command in any workspace. A
    workspace held without the Rust layer (front-end work) would run a cold workspace-wide `cargo clippy` (tens of
    GB, half an hour), so its verification was skipped instead. Target: per-command conditions in `[verify]`
    (changed paths, required layer), or at least a warning when verification needs a layer the workspace lacks.
33. **Integration guide for CLI agents**: `docs/integration/` covers Tomorrow Code only. Document running Claude Code
    or Codex CLI through `exec`: every workspace shares the path `/tmp/tsrc-work`, which the agent must trust once
    (otherwise Claude Code ignores the project's permission allowlist and every build asks for approval); pass the
    prompt on stdin (item 29); set environment on the `exec` (`exec <name> -- env VAR=1 claude ...`), never as a
    prefix in the agent's commands (it breaks allowlists such as `Bash(cargo:*)`); host file tools cannot read
    `/proc/<pid>/root/tmp/tsrc-work` from a sandboxed host, so inspect through `exec`.

### Earlier

1. **A large project with real agents**: done at 2 agents and one-crate verification (bench 0013: 1.8× faster,
   −84% disk). Next: 4+ agents and workspace-wide verification on a machine with enough memory.
2. **Smarter merges**: `[merge.drivers]` in `tsrc.toml` plugs any merge driver into `tsrc integrate`. Next:
   measure mergiraf (syntax-aware, tree-sitter) on the bench 0012 conflicts, then by default for supported languages.
3. **Layered build artifacts beyond Rust**: done (bench 0015: npm and CMake work, 14× on fmt). Next: rebuild
   keyless warm layers when agents' own rebuilds grow, measured with real agents.
4. **Density with real agents**: how many agents fit on one machine when they mostly wait on the model.
5. **Directory renames**: measured on overlayfs: `mv dir` works (coreutils copies on `EXDEV`), and so does renaming a
   directory the agent created; `git mv dir` and `rename(2)` on a base directory fail with "Invalid cross-device
   link". Recipe for the host (integration guide): on that error, stop the holder, `tsrc ws switch`, hold again,
   rerun. Next: count how often real tasks hit it.
6. **More ecosystems**: 10 validated (bench 0005). Not testable on this machine: Java (JDK 8 too old), Gradle/Kotlin,
   C# (dotnet), Ruby, Elixir, Haskell, OCaml, Swift, Dart.
7. **Named workspaces**: **done** (lot A, 2026-12-14). Workspaces, snapshots and holders live under a
   per-repository state root ([ADR 0005](adr/0005-per-repository-state-root.md)); every `tsrc ws` command
   takes a name or a path, and `exec <name>` finds the live holder, which keeps a `flock` on its file. Seen first on a
   Rust and Expo monorepo: a pid that changes at every `hold` had to be copied into each agent brief.
8. **`tsrc ws list` / `status`**: **done** (lot A). Branch, commits ahead of the base, changed files, holder,
   layers fresh or stale, without mounting; `--json` for hosts.
9. **`create --branch`, `hold --detach`**: **done** (lot A). `--branch` creates the branch on the commit or resumes
   it, and refuses a branch checked out in another workspace or worktree; `--detach` returns pid and path once
   mounted. Replaces the hosts' `new-ws.sh`.
10. **Stale layer warning**: **done** (lot A). `run` and `hold` warn on stderr when a layer was warmed for other key
    files (`Cargo.lock`) than the workspace's base; `list` shows it. At `create` no layer is known yet.
11. **Budget on `hold` and `exec`**: **done** (lot B, 2026-12-14). `hold --cpu --memory` puts the holder in a
    systemd user slice with the limits, and every `exec` runs in a scope of that slice: one budget per workspace,
    shared by an agent's parallel commands. Checked: under `--memory 300M`, a 100 MB allocation runs and a 500 MB one
    is killed by the OOM killer, the holder stays. Seen first: 3 building agents, load 14 on 16 cores, 10 GB of swap.
12. **Per-workspace environment**: **done** (lot B). `[env]` in `tsrc.toml`, applied by `run`, `exec` and `warm`;
    `${ws}` is the name, `${ws_index}` the smallest integer free among the repository's named workspaces (from 1;
    warm builds get `warm` and 0); any other `${...}` is an error. Seen first: a shared test database failed 337
    tests, a shared Jest cache gave a green that proved nothing.
13. **Admission for heavy commands**: **done** (lot B). `exec --heavy`, or a command line containing a pattern of
    `[admission] heavy` at a word boundary, waits for one of `slots` `flock` slots (default: a quarter of the cores)
    and then for `min_available` memory (default 4G). Replaces the `until MemAvailable > 4 GB` loops of agent
    briefs.
14. **Snapshot and holder garbage collection**: **done** (lot C, 2026-12-14). `tsrc ws gc` cleans the state
    root: snapshots that are no workspace's base (named, or created by path and recorded) and older than 10 minutes,
    leftovers of interrupted creations and extractions, files of dead holders; with a cache, the warm builds as
    before. Seen first: 15 `snap-*` left in one host directory, disk at 89%.
15. **Configuration outside the repository**: **done** (lot C). `tsrc --config <file>` or `TSRC_CONFIG` > the
    repository's `tsrc.toml` > `$XDG_CONFIG_HOME/tsrc/<repo>.toml` (`<repo>`: the last part of the `origin` URL, else
    the directory), for every reader: `integrate`, `warm`, `run`, `exec`, `list`. Seen first: the file lived on an
    unmerged local branch that had to be rebased before every `warm`.
16. **Pull-request mode for `integrate`** (lot D, ADR first): for repositories that land through PRs, rebase
    on the target, verify, push, and record the verified head SHA; a merge helper refuses when the PR head is no
    longer that SHA, and cleans the workspace only once the forge reports the PR merged. GitHub through `gh` only.
    Seen twice: a branch cleaned after a merge that failed on a conflict.

## Before the public release

Lot E: done with v0.1.0, except lot D (pull-request mode for `integrate`), which comes after.

- **Checks without hosted CI**: no GitHub Actions minutes for now, so `scripts/check.sh` is the gate. Every pull
  request states where it ran and that it passed. A workflow comes back when minutes do, or on a self-hosted runner
  that never runs pull requests from forks; the workspace tests need unprivileged user namespaces, which hosted
  runners restrict.
- **Changelog**: kept current in every pull request (Keep a Changelog, `[Unreleased]`).
- **Names**: only public projects are named in the repository; others are described ("a Rust and Expo monorepo").
- **v0.1.0**: **done** (2026-12-14). [Release](https://github.com/tomorrow-dev/tomorrow-source/releases/tag/v0.1.0)
  with static Linux x86_64 binaries of `tsrc` and `tsrc-fs` and `SHA256SUMS`, built and checked against the
  conformance suite locally; the install steps of the README checked from the public release. crates.io once the
  crates' API is stable.
- **Layout**: ADRs in `docs/adr/` (were `docs/internal/adr/`), an Install section in the README. **Done** 2026-12-14.
- **Repository visibility**: **done** (2026-12-14): public, with a description and topics; history checked with
  gitleaks before (62 commits, no leak).

### Audit before v0.1.0 (2026-12-14)

A fresh-context review of the crates and `tsrc-fs`: the style passes (clippy pedantic, no `unsafe`, flock liveness,
atomic create), the behaviour does not yet. Five defects were reproduced. All of F1 to F5 lands before the tag;
the nice-to-haves go to 0.2.

- **F1, data safety**: **done** (2026-12-14). Snapshots made with `git archive` drop `export-ignore` files and rewrite `export-subst` ones,
  so agents start on a dirty tree (extract from the tree instead); `refresh` parses paths without `-z` (misses
  overlaps and corrupts the index on non-ASCII paths, one argv for every path), detaches a branch workspace (move the
  branch instead), and resolves `rev` twice (a snapshot named after one commit can hold another); `destroy`, `switch`,
  `refresh` and `status` accept any directory (`destroy ~/src/app` deletes it): check it is a workspace; the package
  stores and admission slots live in shared `/tmp` paths another user can take over (per-user directories); `tsrc
  --help` shows `integrate`'s text on `log`; `sam-claude` (a personal wrapper) is the default agent command of the
  real-agent benches.
- **F2, robustness**: **done** (2026-12-14). Two `create --branch` at once can attach the same branch (one lock across check and attach);
  `run` and path workspaces record no holder, so `destroy`, `switch` and `refresh` go ahead under a live agent (`run`
  takes a shared lock, mutations an exclusive one; `switch` writes `backend` crash-safely); `gc` can delete a snapshot
  or warm build still mounted after a `refresh` (record what each mount uses); a holder whose pid is not written yet
  reads as dead; `gc` fails in a repository without a state root; temporary names keyed on the pid collide between
  threads of one host (`tempfile`); `TSRC_SCOPED` and `TSRC_ADMITTED` leak into agents' commands and disable nested
  limits; admission waits forever when the threshold exceeds the machine's memory; `integrate` reads its policy from
  the agent's commit (read `tsrc.toml` from the target, add a verification timeout, report a lost compare-and-swap
  as an outcome); `Layer` accepts `..`.
- **F3, FUSE backend, experimental**: **done** (2026-12-14). `rmdir` and `unlink` remove non-empty directories (return `ENOTEMPTY`,
  `EISDIR`, `ENOTDIR`); servers outlive their parent (unmount when it dies, kill and wait on every error path); no
  panic on a failed mount; English comments. `tsrc ws switch` is documented as experimental; `forget` and rename flags
  go to 0.2.
- **F4, the API hosts pin**: **done** (2026-12-14). Typed errors per crate (`thiserror`); `#[non_exhaustive]` and private fields with
  accessors; newtypes instead of `nix` lock types; `State::create(name, rev, branch)` with the branch check, index
  and path registration now in the CLI; `Workspace::command` with `[env]`; `warm` without the CLI binary; no hidden
  environment inputs or stderr output in the libraries; one name per idea (`resolve`, `gc`, `run`/`run_env`), no dead
  `Config::load`; `tsrc-ws` and the CLI split into modules; one JSON encoder (`serde_json`); exit code 125 for tsrc's
  own errors and 128+N for signals; `warm` follows the state root and `--repo`; `tsrc ws stop <name>`; context on
  missing `systemd-run`; ADR 0004 and 0005 corrected.
- **F5, tests in the gate**: **done** (2026-12-14). Mounted end-to-end tests of `create`, `run`, `hold`, `exec`, `destroy`, `switch`, budget,
  admission and `--detach` (skipped, and said so, without user namespaces or `systemd --user`); CLI tests (help, exit
  codes, `--config`, `gc` in a fresh repository); `export-ignore`, non-ASCII refresh and branch refresh as
  regressions; the conformance suite on overlayfs and FUSE in `scripts/check.sh`.
- **G, second review**: **done** (2026-12-14). A second fresh-context review found three items of F1 and F2 half
  done and reproduced each: a path workspace and a named one could share a branch, `gc --cache` removed the
  subdirectories of any directory, and one `layer-bases` file per workspace let `gc` remove a warm build under a live
  holder. Fixed with regression tests: the branch check and `gc` see path workspaces; warm caches carry a marker and
  only `<dir>-<key>` builds are candidates; each mount records what it uses under its pid. Also: snapshots and
  workspaces are renamed before removal, `refresh` records its intent and moves the branch first (completed by the
  next `refresh`, refused by mounts meanwhile), `list` reports a broken entry instead of failing, `integrate` refuses
  uncommitted or untracked files, `Outcome` and the configuration structs are `#[non_exhaustive]`, exit codes 2 and
  127 join 125, limits are checked before systemd sees them, `switch_command` for threaded hosts, a cache not owned
  by the user is never used.

## Build

17. Cargo workspace skeleton: done for `tsrc-ws` and `tsrc-cli`; `tsrc-store` and `tsrc-daemon` to come.
18. `tsrc-ws`: **started**, `tsrc ws create|run|destroy` at parity with `ws.sh` on overlayfs (conformance 23/24).
   `tsrc ws switch` moves a workspace to tsrc-fs (changes kept, `git mv` of a base directory works). Conformance:
   overlay 23/24 (no rename of base directories), FUSE 23/24 (no `O_TMPFILE`: fuser 0.15 lacks FUSE_TMPFILE). `tsrc ws refresh`
   moves the base forward when the agent touched none of the changed files (bench 0008). Remaining: `O_TMPFILE` on FUSE.
19. `tsrc integrate`: **done**: lock, rebase, declared verification (`tsrc.toml`), move the target by compare and
   swap, union merges for declared files; works in any Git checkout. Next: use it in the real-agent benches.
20. `tsrc-daemon`: operation log **done** (`tsrc log`: one JSON line per `tsrc integrate`, in the common git dir).
    Crash recovery: atomic `tsrc ws create`, `tsrc ws gc`; the lock of
    `tsrc integrate` is a `flock`, released when its holder dies, and `main` moves by compare and swap. Per-agent cgroups: **done** (`tsrc ws run --cpu --memory`). Warm builds: **done** (`tsrc ws warm`, keyed by
    lockfiles; `tsrc ws gc` evicts and cleans after crashes).
21. **`tsrc ws hold` and `tsrc ws exec`**: **done**. A holder process in the outer namespaces, so a host process (Tomorrow
    Code's file tools) reaches the workspace at `/proc/<pid>/root/tmp/tsrc-work` and runs commands inside it
    ([integration guide](integration/tomorrow-code.md)).
22. **Native in Tomorrow Code** (ADR 0003, point 7): pinned crate dependency behind a workspace-provider interface in
    `tmrw-worktree`, on by default after a probe mount, silent fallback to Git worktrees; `tsrc integrate` everywhere.
    Preconditions: item 1 measured, crash recovery, base refresh, stable API. Coordinate with Tomorrow Code's owners.
23. MCP server: **deferred** (2026-12-09); Tomorrow Code integrates through the crates. When it comes: stdio with
    `rmcp`, the whole workspace lifecycle. `tomorrow-trace` crate.
24. Optional: a merge queue for repositories whose verification is too slow to run under a lock; tsrc-fs early
    conflict detection; native storage, then several machines.
25. **pnpm in a warm layer**: **done** ([bench 0016](benchmarks/0016-pnpm-warm-layer.md): 0.54 s, 2 MB). A pnpm `node_modules` (symlinks into `.pnpm`) works in workspaces; tsrc sets the global
    stores of package managers that link (pnpm, Bun, uv) to one path shared by every workspace and warm build
    (the user's cache, `~/.cache/tsrc`). Criterion: `pnpm install --frozen-lockfile` over the warm layer writes < 5 MB in < 1 s.
26. **Guessed layers**: **done**. Without `tsrc.toml`, an extensible table (lockfile -> layer directory, key, warm command)
    declares the layer of each recognised ecosystem; an unknown repository runs without layers; `tsrc.toml` wins.
27. **Work directory recreated**: **done**: every mount (`run`, `hold`, `warm`) creates it when missing, checked
    with a missing `TSRC_WORK` (2026-12-13).

## Done

| Item | Result |
|------|--------|
| **Real agents, large workspace** | [bench 0013](benchmarks/0013-real-agents-large-workspace.md): 2 agents, 1.8× faster, −84% disk |
| **Real agents, real build** | [bench 0012](benchmarks/0012-real-agents-build.md): workspaces 7.4× faster than Git worktrees with sccache, −9% cost, −69% disk |
| Real agents, no build | [bench 0011](benchmarks/0011-real-agents-sync-union.md): plain worktrees with `merge=union` match Tomorrow Source |
| Real agents, central merge queue | [bench 0010](benchmarks/0010-real-agents.md): loses to agents that integrate themselves; dropped (ADR 0003) |
| FUSE workspaces against Git worktrees | [bench 0001](benchmarks/0001-fuse-vs-worktrees.md) |
| End-to-end simulation | [bench 0002](benchmarks/0002-simulation.md) |
| Real verification, adaptive batches | [bench 0003](benchmarks/0003-real-verification.md): ×2.2 over one by one |
| Shared build caches | [bench 0004](benchmarks/0004-cache-build.md): same path for every agent is the key |
| Ecosystems in a workspace | [bench 0005](benchmarks/0005-ecosystems.md): 10 ecosystems, no difference |
| Layered build artifacts (Rust) | [bench 0006](benchmarks/0006-layered-build-artifacts.md): 6× faster, 54× less disk |
| Behaviour conformance suite | [bench 0007](benchmarks/0007-conformance.md): 23/24; directory rename handled by `ws.sh switch` |
| Stale bases | [bench 0008](benchmarks/0008-stale-bases.md): every task lands, wasted attempts −40% |
| Density and per-agent cgroups | [bench 0009](benchmarks/0009-density.md): ~1 core and 0.5 GB per building agent |
| Universal workspace: real `.git`, real user, fixed path | `bench/ws.sh` |
| Docs in English | ADRs, spec and benchmark notes |

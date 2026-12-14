# Tomorrow Source

Source control for fleets of coding agents. Research preview: architecture, benchmarks, prototypes and a first `tsrc`
command. Current design: `docs/adr/0003-*.md`. Tracker: `docs/backlog.md`.

## Commands

- `scripts/check.sh`: every check (ShellCheck, Ruff, rustfmt, clippy, cargo test with
  mounted CLI tests, tsrc-fs tests, conformance on overlayfs and FUSE, doc links).
  Must be green.
- `cargo build --release --target-dir /tmp/tsrc-target`: the `tsrc` binary (workspace `crates/`).
- `TSRC_WS="/tmp/tsrc-target/release/tsrc ws" bench/conformance.sh`: conformance on the Rust workspaces.
- `cargo build --release --manifest-path bench/tsrc-fs/Cargo.toml --target-dir /tmp/tsrc-target`: `tsrc ws` finds
  `tsrc-fs` next to `tsrc` (or `TSRC_FS`); `TSRC_BACKEND=fuse` runs the conformance suite on FUSE.
- Frozen repository to replay: `git clone --mirror https://github.com/tomorrow-dev/tomorrow-code /tmp/tsrc-src.git`

## Code map

- `crates/tsrc-ws`: workspaces (namespaces, overlay mounts, layers); `crates/tsrc-cli`: the `tsrc` binary.
- `crates/tsrc-ws/src/state.rs`: state root `<git-common-dir>/tsrc/` (named workspaces, snapshots, holders; ADR 0005).
- `crates/tsrc-config`: `tsrc.toml` (integrate, verify, merge, build layers).
- `crates/tsrc-integrate`: lock, rebase, verification from `tsrc.toml`, move the target branch.
- `bench/ws.sh`: universal workspace (overlayfs + user namespaces); `bench/tsrc-fs/`: FUSE workspace.
- `bench/real_agents.py` (no build) and `bench/real_agents_build.py` (Rust build): real Claude Code agents.
- `bench/sim.py`: agents and merge queue simulator; `bench/matrix*.sh` drive it.
- `bench/conformance.{sh,py}`: behaviour suite, workspace against a normal clone.
- `docs/benchmarks/NNNN-*.md` + `bench/results/NNNN.jsonl`: one note and its raw data per benchmark.

## Pitfalls

- Never run a benchmark on a live repository or at normal priority: copies under `/tmp`, `nice -n19 ionice -c3`.
- `~/.cargo/config.toml` may force `rustc-wrapper = "sccache"`: benches set `RUSTC_WRAPPER=""` and
  `CARGO_INCREMENTAL=0`, and never stop the global sccache server (use `SCCACHE_SERVER_PORT` for a private one).
- overlayfs `volatile` leaves a marker in workdir that forbids remounting: empty workdir before each mount.
- Unprivileged overlayfs cannot rename a lower directory (`EXDEV`: `git mv dir` fails, `mv` copies instead):
  `tsrc ws switch` moves the workspace to tsrc-fs.
- Overlay workdir contains a mode-000 `work/` owned by the namespace root: delete with `unshare -r rm -rf`.
- `pkill -f <pattern>` matches the calling shell too: use a bracket trick (`'si[m]\.py'`).
- `bench/tsrc-fs` keeps its own empty `rustfmt.toml`: the root one (width 120) must not reformat it.
- `tsrc ws run` unshares in-process: it must stay single-threaded before `exec`. `main` calls
  `tsrc_ws::run_helper()` first: `create` and `warm` re-execute the binary as the namespace helper.
- `git read-tree -m` checks the work tree: `tsrc ws refresh` rewrites index entries with `update-index --index-info`.
- `tsrc ws run --cpu/--memory`, `hold --cpu/--memory` and `exec` into a budgeted holder re-execute themselves under
  `systemd-run --user --scope` (`TSRC_SCOPED` stops the loop); an admitted heavy `exec` re-runs with `TSRC_ADMITTED`.
- A `tsrc ws` argument without `/` is a workspace name: tests and scripts pass paths as `./ws` or absolute.
- Everything is in English.

# Contributing to Tomorrow Source

This page tells you how the repository is laid out, the checks a change must pass, and how to get a pull request
merged.

Before you start, read the [Code of Conduct](CODE_OF_CONDUCT.md). To report a vulnerability, follow
[SECURITY.md](SECURITY.md) instead of opening an issue.

## Where to talk

- **Questions and ideas:** the [tomorrow-dev discussions](https://github.com/orgs/tomorrow-dev/discussions). Talk
  about a large change there before you write it, so you do not build something that will not be merged.
- **Bugs and benchmark results:** [issues](https://github.com/tomorrow-dev/tomorrow-source/issues/new/choose),
  through the issue forms.

## What you need

Linux with unprivileged user namespaces (`unshare -r` works), `git`, Python 3.12, a Rust toolchain, `fusermount3`,
and [`uv`](https://docs.astral.sh/uv/) (it runs ShellCheck and Ruff without installing them).

## The repository

| Path | What it holds |
| --- | --- |
| `crates/` | The `tsrc` command: `tsrc-ws` (workspaces), `tsrc-integrate` (self-integration), `tsrc-cli`. |
| `bench/` | Prototypes and benchmark scripts: the FUSE workspace (`tsrc-fs/`), the universal workspace (`ws.sh`), the agent and merge queue simulator (`sim.py`), the conformance suite. See [bench/README.md](bench/README.md). |
| `bench/results/` | Raw results (JSON lines) behind each benchmark note. |
| `docs/benchmarks/` | One note per benchmark: setup, numbers, what they show, limits. |
| `docs/adr/` | Architecture decision records. The highest number in force is the current design. |
| `docs/spec/` | Specifications meant to outlive this repository, such as the tomorrow-trace provenance format. |
| `docs/backlog.md` | This repository's tracker. |
| `scripts/check.sh` | Every check, in one command: lint, unit and end-to-end tests, conformance on overlayfs and FUSE. Mounting tests need unprivileged user namespaces (and systemd's user manager for the budget test); without them they are skipped with a message. |

## Make a change

1. Run every check: ShellCheck, Ruff, rustfmt, clippy and tests of the Rust workspace, the build of `tsrc-fs`, and
   the relative links in the docs.

   ```sh
   scripts/check.sh
   ```

2. Benchmarks must not disturb the machine they run on: run them at the lowest priority (`nice -n19 ionice -c3`),
   on copies under `/tmp`, never on the repository you point them at, and never against a shared build cache server.

3. Commit as [Conventional Commits](https://www.conventionalcommits.org/), one change each, with a body that says
   why.

## What a pull request needs

- One change, made of small commits that each pass `scripts/check.sh`.
- `scripts/check.sh` green. There is no CI on this repository: a green local check is the merge guard, so say in the
  pull request that you ran it.
- For a benchmark: the script, its raw results in `bench/results/`, and a note in `docs/benchmarks/` that states the
  setup, the numbers, what they show and their limits. A single run is reported as such.
- A decision that outlives the pull request is an ADR in `docs/adr/`.

## Releasing

For maintainers. There is no hosted CI, so a release is built and checked on a maintainer's machine:

1. On `main`, `scripts/check.sh` green. Move `[Unreleased]` in `CHANGELOG.md` to `[X.Y.Z] - date`, bump `version`
   in `Cargo.toml` and `bench/tsrc-fs/Cargo.toml`, merge that through a pull request.
2. Build the static binaries and check them against the conformance suite:

   ```sh
   cargo build --release --locked --target x86_64-unknown-linux-musl --target-dir /tmp/tsrc-musl
   cargo build --release --locked --manifest-path bench/tsrc-fs/Cargo.toml --target x86_64-unknown-linux-musl \
     --target-dir /tmp/tsrc-musl
   TSRC_WS="/tmp/tsrc-musl/x86_64-unknown-linux-musl/release/tsrc ws" TSRC_EXPECT_DIFF=rename_base_directory \
     bench/conformance.sh
   ```

3. Pack `tsrc` and `tsrc-fs` as `tsrc-X.Y.Z-x86_64-linux.tar.gz`, write `SHA256SUMS`, tag `vX.Y.Z` and create the
   GitHub release with both files and the changelog section as notes.

## License

By contributing, you agree that your contributions are licensed under the [Apache License, Version 2.0](LICENSE).

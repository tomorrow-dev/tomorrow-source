#!/usr/bin/env bash
# The merge guard: every check this repository has. Run it before every pull request.
set -euo pipefail
cd "$(dirname "$0")/.."
step() { printf '\n== %s\n' "$*"; }

step "ShellCheck"
uvx --quiet --from shellcheck-py shellcheck -S warning scripts/*.sh bench/*.sh

step "Python: Ruff (lint, format) and compile"
uvx --quiet ruff check bench/
uvx --quiet ruff format --check bench/
python3 -m py_compile bench/*.py

export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-/tmp/tsrc-target}
step "Rust (workspace): fmt, clippy, tests"
cargo fmt --check
cargo clippy -q --all-targets -- -D warnings
cargo test -q

step "Rust (bench/tsrc-fs): fmt, clippy, build, test"
cargo fmt --manifest-path bench/tsrc-fs/Cargo.toml --check
cargo clippy -q --manifest-path bench/tsrc-fs/Cargo.toml --release -- -D warnings
cargo build -q --manifest-path bench/tsrc-fs/Cargo.toml --release
cargo test -q --manifest-path bench/tsrc-fs/Cargo.toml --release

step "Conformance: workspaces behave like a clone (overlayfs, then FUSE)"
if unshare -r true 2>/dev/null; then
  cargo build -q --release
  # Known differences: overlayfs cannot rename a base directory (EXDEV), tsrc-fs has no O_TMPFILE.
  TSRC_WS="$CARGO_TARGET_DIR/release/tsrc ws" TSRC_EXPECT_DIFF=rename_base_directory bench/conformance.sh | tail -1
  TSRC_WS="$CARGO_TARGET_DIR/release/tsrc ws" TSRC_BACKEND=fuse TSRC_EXPECT_DIFF=o_tmpfile bench/conformance.sh | tail -1
else
  echo "skipped: no unprivileged user namespaces here"
fi

step "Docs: relative links resolve"
python3 - <<'PY'
import pathlib, re, sys
bad = []
for md in pathlib.Path(".").rglob("*.md"):
    if ".git" in md.parts:
        continue
    for target in re.findall(r"\]\(([^)#\s]+)", md.read_text()):
        if "://" in target or target.startswith("mailto:"):
            continue
        if not (md.parent / target).exists():
            bad.append(f"{md}: {target}")
print("\n".join(bad) or "all links resolve")
sys.exit(1 if bad else 0)
PY

printf '\nAll checks passed.\n'

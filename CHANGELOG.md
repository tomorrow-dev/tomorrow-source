# Changelog

All notable changes to this project are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project will follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html) from its first release.

## [Unreleased]

### Added

- Architecture: a layered daemon with overlayfs workspaces, an adaptive merge queue and Git as the first store
  (ADR 0002), replacing parts of ADR 0001.
- tomorrow-trace, a draft provenance format for changes made by coding agents.
- Benchmarks 0001 to 0010: workspaces against Git worktrees, end-to-end simulation, real verification, shared build
  caches, ecosystems, layered build artifacts, a behaviour-based conformance suite, stale bases, density with per-agent limits, and real agents against plain Git worktrees.
- `ws.sh switch`: move a workspace from overlayfs to tsrc-fs, keeping its changes, to rename directories from
  the base.
- Prototypes: `tsrc-fs` (FUSE workspace), `ws.sh` (universal workspace), `sim.py` (agents and merge queue).

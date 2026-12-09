# Bench 0015 — warm build layers beyond Rust: npm and CMake

Date: 2026-12-09. `bench/warm-layers.sh`, raw results in `bench/results/0015.jsonl`.

## Setup

For each project, one agent cycle: prepare (install or configure and build), append a comment to one source file,
verify (type-check, or rebuild and run the tests). The cycle runs in a `tsrc` workspace twice:

- **without a warm layer**: the agent prepares from scratch, as in a fresh Git worktree;
- **over a warm layer**: `tsrc ws warm` built the layer declared in `tsrc.toml` once (`node_modules`, or `build`),
  and the agent's workspace mounts it with `--layer`.

"Disk" is what the agent itself writes (its layers). One run per project, 2 build jobs, lowest priority.

## Results

| Project | Layer | Agent without warm layer | Agent over the warm layer | Warm build, once |
|---------|-------|--------------------------|---------------------------|------------------|
| [ky](https://github.com/sindresorhus/ky) (TypeScript, npm) | `node_modules` | 18.3 s, 178 MB | **4.2 s, 2 MB** | 8.7 s, 177 MB |
| [fmt](https://github.com/fmtlib/fmt) (C++, CMake + Ninja, tests) | `build` | 135.4 s, 46 MB | **9.8 s, 22 MB** | 194.8 s, 46 MB |
| [cJSON](https://github.com/DaveGamble/cJSON) (C, CMake + Ninja, tests) | `build` | 4.3 s, 4 MB | 1.5 s, 4 MB | 2.7 s, 3 MB |

Every cycle passed its verification.

## Reading

- **The mechanism is not Rust-specific.** npm's `node_modules` and a CMake build directory both work as warm layers:
  CMake and Ninja keep absolute paths, which hold because every workspace sees the same path.
- **The gain follows the size of the build**: 14× on fmt, 4× on ky, little on cJSON, whose build takes seconds.
- **npm writes almost nothing per agent** (2 MB against 178 MB): `npm install` over a warm `node_modules` only
  checks it. A C++ agent still writes the objects and test binaries its change rebuilds (22 MB).

## How often to rebuild the warm base

`tsrc ws warm` keys a layer by its declared key files (lockfiles, toolchain files). For npm that is the
`package-lock.json`: a dependency change makes a new warm layer, anything else reuses it. CMake has no lockfile, so a
layer keyed on nothing is reused for every base, and each agent rebuilds what changed since it was built: cheap while
`main` moves a little, more as it drifts. The policy that follows: key on lockfiles, and rebuild a keyless layer when
agents' own rebuilds grow (to measure with real agents).

## Limits

One run per project, one agent at a time; the cold npm run filled npm's download cache, which the warm build then
used.

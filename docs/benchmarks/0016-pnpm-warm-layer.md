# Bench 0016 — pnpm in a warm layer, with a shared store

Date: 2026-12-13. `bench/warm-layers.sh ts-pnpm`, raw results in `bench/results/0016.jsonl`.

## Why

On a pnpm project, an agent in a workspace reinstalled everything: pnpm cannot hard-link from the user's store
(another filesystem than the workspace), so it made a store inside the workspace, 165 MB per agent, and the install
took 3-4× longer than in a Git worktree.

## Change

`tsrc ws run`, `hold` and `exec` give every command one global store per package manager that links, shared by every
workspace and warm build, next to the work directory: `/tmp/tsrc-cache/<manager>` (`TSRC_CACHE` overrides; a store the
user set is kept). Covered: pnpm (`pnpm_config_store_dir`, and `npm_config_store_dir` for pnpm < 11), Bun
(`BUN_INSTALL_CACHE_DIR`), uv (`UV_CACHE_DIR`). The warm `node_modules` and the agents then agree on the store, so pnpm
sees the layer as up to date.

## Setup

[ni](https://github.com/antfu/ni) (TypeScript, pnpm 12, 199 MB of `node_modules`), layer `node_modules`, prepare
`pnpm install --frozen-lockfile`, verify `pnpm run build`. Same cycle as bench 0015; "prepare alone" is the install in
a fresh workspace over the warm layer.

## Results

| | Time | Written by the agent |
|-|------|----------------------|
| Prepare alone over the warm layer | **0.54 s** | **2 MB** |
| Agent cycle over the warm layer | 3.1 s | 2 MB |
| Agent cycle without warm layer | 42.0 s | 203 MB |
| Warm build, once | 44.3 s | 224 MB |

Shared store after the run: 193 MB, once for every workspace. Criterion (< 5 MB, < 1 s): met. Every cycle passed.

## Reading

- **A pnpm `node_modules` works as a warm layer**: its symlinks into `.pnpm` are relative and resolve inside the layer.
- **The store must not live in the workspace.** Without the shared store, pnpm put it under the work directory
  (`/tmp/tsrc-work/.pnpm-store`): the frozen install over the warm layer was already quick (0.56 s, 2 MB), but the
  store of the warm build was thrown away with its throwaway workspace, so any install that changes a dependency
  downloaded it again.
- **No hard links across mounts.** The workspace and its layers are their own mounts, so pnpm copies into them
  whatever the store: an agent without a warm layer still writes 203 MB. The warm layer is what removes that copy.

## Limits

One run, one agent. Bun and uv get the same shared store but were not measured here.

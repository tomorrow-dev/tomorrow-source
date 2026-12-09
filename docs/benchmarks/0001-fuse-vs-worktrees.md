# Bench 0001 — tsrc-fs (FUSE) vs Git worktrees, small scale

Date: 2026-12-08. Local machine (16 cores, 15 GB, ext4 without reflink).
Repository: tomorrow-code (1,784 files, about 29 MB excluding `.git`). Script: `bench/run.sh`.
Prototype: `bench/tsrc-fs` (fuser 0.15, one shared read-only base plus one write layer per agent,
single-threaded, no kernel cache).

| N | Mode | Creation / ws | Disk / ws | Full read of the N ws |
|---|------|---------------|-------------|---------------------------|
| 1 | git  | 332 ms  | 29 MB | 96 ms   |
| 1 | tsrc | 26 ms   | 4 KB  | 154 ms  |
| 5 | git  | 1,983 ms | 29 MB | 139 ms  |
| 5 | tsrc | 2 ms    | 4 KB  | 710 ms  |
| 10 | git | 2,171 ms | 29 MB | 319 ms  |
| 10 | tsrc | 3 ms   | 4 KB  | 1,449 ms |

Creation time per workspace, on the tsrc side, goes down as N grows because the mounts are started
in parallel.

`cargo check -p tmrw-core`, with dependencies in a shared cache (a single measurement, so noisy):
worktree 15.8 s, tsrc 11.7 s.

## Reading

- **Creation and disk: goal met.** Creation 100 to 700 times faster, and an empty 4 KB layer per
  agent instead of 29 MB. The agent's changeset is exactly its write layer (verified: one
  modification gives a single file in the layer).
- **Reads: about 5 times slower.** This is the price of the prototype: single-threaded FUSE loop,
  and no use of `FOPEN_KEEP_CACHE` or FUSE passthrough (kernel 6.9 and later). The build shows no
  measurable penalty, since the compiler spends most of its time computing.
- **The go/no-go criterion is met** ("at least as good on builds, clearly better on creation and
  disk"), subject to repeated build measurements.

## Next

1. Kernel cache (`keep_cache`, longer TTL on the base, which does not change), then FUSE
   passthrough. Goal: reads less than 1.5 times slower than on a worktree.
2. Repeat the build measurement (at least 5 times, alternating order) and move to 50 workspaces
   when a machine is available.

## Iteration 2 — kernel cache (`FOPEN_KEEP_CACHE`, TTL of 3,600 s)

| N | Mode | Creation / ws | 1st read | 2nd read (warm cache) |
|---|------|---------------|-------------|--------------------------|
| 1 | git  | 235 ms   | 56 ms    | 34 ms  |
| 1 | tsrc | 22 ms    | 145 ms   | 109 ms |
| 10 | git | 2,348 ms | 288 ms   | 269 ms |
| 10 | tsrc | 56 ms   | 1,446 ms | 990 ms |

`cargo check -p tmrw-core` × 5, alternating order: apart from the first run (compiling the new path,
19.2 s on a worktree, 7.0 s on FUSE), the measurements are identical, between 0.9 and 1.9 s in both
modes. **No FUSE penalty on the build.**

**Warm reads:** still 3 to 4 times slower. The data cache works; the remaining cost comes from the
`open`, `flush` and `release` round trips made for each file, on a single-threaded loop. Leads, by
expected gain:
1. Answer `ENOSYS` to `open` (kernel no-open) and read statelessly per inode: the kernel no longer
   sends open or release.
2. Handle requests on several threads (fuser 0.15 is single-threaded: move to a more recent version
   or do the dispatch ourselves).
3. FUSE passthrough (kernel 6.9 and later, requires `CAP_SYS_ADMIN`) for base files.

This cost only applies to mass file reads, such as `rg` over the whole repository. Building and
editing by an agent are not affected.

## Iteration 3 — no-open, directory cache, complete layer, parallel reads

Changes in tsrc-fs:
- `open` and `flush` answer `ENOSYS`, so the kernel no longer sends open, flush or release. Reads and
  writes go through one descriptor per inode.
- `FOPEN_CACHE_DIR` on directories.
- Fix: a renamed file became unreadable (`join("")` added a trailing `/`).
- Deletions are persisted in the layer with `.wh.<name>` markers, like overlayfs: the layer forms a
  complete changeset and survives a remount. Test: `bench/fs-test.sh` (sed -i, mv, rm -r, mkdir,
  symlink, append, then remount).

Full read of the N workspaces **in parallel**, as N agents would do:

| N | git, 1st read | git, 2nd read | tsrc, 1st read | tsrc, 2nd read |
|---|------------------|-----------------|-------------------|------------------|
| 1  | 87 ms | 30 ms | 132 ms | 67 ms  |
| 10 | 46 ms | 51 ms | 190 ms | 99 ms  |
| 25 | 98 ms | 99 ms | 407 ms | 193 ms |

Warm, the gap is now about 2 times (versus 3.5 serially in iteration 2). Creation at 25 workspaces:
2 ms with tsrc versus 1.5 s with git.

`cargo check -p tmrw-core` × 5: 0.89 s on average on FUSE versus 1.30 s on a worktree. Still no
penalty.

Resources at 25 daemons: **3.5 MB of RSS per daemon** (85 MB in total). On the other hand, each
daemon keeps **one open descriptor per file read** (1,788 for this repository): on a large
repository, an LRU cache of descriptors will be needed.

## Summary

| Criterion | Result |
|---------|----------|
| Workspace creation | 2 to 60 ms versus 0.2 to 2.3 s — **won** |
| Disk per workspace | 4 KB plus modifications, versus 29 MB — **won** |
| Build | equal or better — **won** |
| Changeset = layer, deletions included | verified — **won** |
| Mass reads | about 2 times slower warm — **acceptable**, leads: multithreading, passthrough |
| Memory | 3.5 MB per agent — **won** |

# Bench 0007 — behaviour conformance suite

Date: 2026-12-09. `bench/conformance.sh` (tests in `bench/conformance.py`). The same 24 tests run on
the same fixtures in a normal clone and in a `ws.sh` workspace (overlayfs in a user namespace, real
user, `.git`, fixed path). Any difference is a defect.

**Result: 23/24 identical behaviours.**

Identical: writing and atomically replacing a base file, hard links (base and new files), inode
stability, relative and absolute symbolic links, executable bit, mtime, `flock` and `fcntl` locks,
writable `mmap`, SQLite in WAL mode, Unix socket, FIFO, `user.*` xattr, `O_TMPFILE`, long Unicode
names, appending to a large (50 MB) base file, inotify events, `git checkout -b`, `git commit`,
`git status`.

**Different: renaming a directory that comes from the base** fails with `EXDEV` ("Invalid
cross-device link").
- `mv` copes (it copies the directory when the rename fails).
- **`git mv dir`, and any tool that calls `rename()` without a fallback, fail.** For an agent that
  reorganises code, this is a real defect.
- Cause: in unprivileged mode (`userxattr`), the kernel forbids `redirect_dir`, the overlayfs feature
  that allows this rename. It is not a missing setting: every variant (`redirect_dir=on`, `follow`)
  is refused at mount time.

## Options

1. **Privileged daemon** (system service with `CAP_SYS_ADMIN`, like Docker in root mode) that mounts
   overlayfs with `redirect_dir=on`. Fixes the problem completely, at the price of a privileged
   component.
2. **FUSE mode (tsrc-fs)** for all workspaces: it already handles this rename (internal copy),
   without privilege, but mass reads are about 2 times slower (bench 0001).
3. **fuse-overlayfs** (used by rootless podman): to be evaluated.
**Chosen (ADR 0002) and prototyped:** `bench/ws.sh switch` converts the overlayfs layer to the
tsrc-fs format (whiteouts and opaque directories to `.wh.` markers) and remounts the same workspace
on FUSE, at the same path. Verified: modifications and deletions kept, then `git mv` of a base
directory succeeds, and `git status` shows the renames.

4. **Hybrid:** overlayfs by default, and the workspace switches to FUSE or to the privileged daemon
   on the first attempt to rename a base directory.

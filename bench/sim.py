#!/usr/bin/env python3
"""Simulation of N agents in parallel that replay the real history of a repository.

Each recent commit becomes a task. An agent opens a workspace on the current head of main,
"thinks" (sleep), applies the commit's diff, then submits its changeset to a merge queue. The
queue applies the changesets with a 3-way merge on main, verifies in batches and integrates. A
rejected task (conflict or failed verification) goes back to the task queue.

Workspaces compared:
  git      one Git worktree per agent
  tsrc     tsrc-fs (FUSE): a shared snapshot plus one layer per agent
  overlay  kernel overlayfs in a user namespace (no root)

Usage: sim.py <repo> --backend git|tsrc|overlay [--agents N] [--tasks K] [--batch B]
              [--think S] [--verify none|check] [--out file.jsonl]
"""

import argparse
import json
import os
import queue
import shutil
import stat
import subprocess
import threading
import time
from pathlib import Path

FS = os.environ.get("TSRC_FS", "/tmp/tsrc-target/release/tsrc-fs")


def sh(cmd, cwd=None, inp=None, check=True, env=None):
    r = subprocess.run(cmd, cwd=cwd, input=inp, capture_output=True, shell=isinstance(cmd, str), env=env)
    if check and r.returncode:
        raise RuntimeError(f"{cmd}: {r.stderr.decode(errors='replace')[:500]}")
    return r


def ms(t0):
    return (time.monotonic() - t0) * 1000


class Stats:
    def __init__(self):
        self.lock = threading.Lock()
        self.v = {}

    def add(self, k, x=1):
        with self.lock:
            self.v.setdefault(k, []).append(x)


# ---------------------------------------------------------------- repository and snapshots


class Repo:
    def __init__(self, src, root, k):
        self.root = root
        self.repo = root / "repo"
        sh(["git", "clone", "-q", "--local", str(src), str(self.repo)])
        shas = sh("git log --no-merges --format=%H -- crates", cwd=self.repo).stdout.decode().split()
        self.tasks = []
        for c in reversed(shas[:k]):
            patch = sh(["git", "diff-tree", "-p", "--binary", f"{c}^", c], cwd=self.repo).stdout
            files = (
                sh(["git", "diff-tree", "--no-commit-id", "-r", "--name-only", c], cwd=self.repo)
                .stdout.decode()
                .split()
            )
            self.tasks.append({"id": c[:8], "patch": patch, "files": files})
        start = sh(["git", "rev-parse", f"{shas[k - 1]}^"], cwd=self.repo).stdout.decode().strip()
        self.integ = root / "integ"
        sh(["git", "worktree", "add", "-q", "-b", "sim-main", str(self.integ), start], cwd=self.repo)
        self.head = start
        self.head_lock = threading.Lock()
        self.snap_lock = threading.Lock()
        self.snaps = {}
        self.last_snap = None

    def current(self):
        with self.head_lock:
            return self.head

    def snapshot(self, sha, stats):
        """Read-only tree of `sha`, shared by the agents (tsrc, overlay)."""
        with self.snap_lock:
            if sha not in self.snaps:
                t0 = time.monotonic()
                d = self.root / "snap" / sha[:12]
                prev = self.snaps.get(self.last_snap)
                if prev is None:
                    d.mkdir(parents=True)
                    sh(f"git -C {self.repo} archive {sha} | tar -x -C {d}")
                else:
                    sh(["cp", "-al", str(prev), str(d)])
                    changes = (
                        sh(["git", "diff", "--name-status", "--no-renames", self.last_snap, sha], cwd=self.repo)
                        .stdout.decode()
                        .splitlines()
                    )
                    keep = []
                    for line in changes:
                        st, path = line.split("\t", 1)
                        (d / path).unlink(missing_ok=True)  # never write into a shared inode
                        if st != "D":
                            keep.append(path)
                    if keep:
                        sh(["sh", "-c", f'git -C {self.repo} archive {sha} -- "$@" | tar -x -C {d}', "_"] + keep)
                stats.add("snapshot_ms", ms(t0))
                self.snaps[sha] = d
                self.last_snap = sha
            return self.snaps[sha]


# ---------------------------------------------------------------- workspaces


def drop_ignored(repo, lower, paths):
    """Drop the new files that .gitignore excludes (build artifacts: node_modules, vendor,
    target, obj...). A file already present in the base is always kept."""
    new = [p for p in paths if not (lower / p).exists()]
    if not new:
        return paths
    env = dict(os.environ, GIT_WORK_TREE=str(lower))
    r = sh(
        ["git", "check-ignore", "--no-index", "--stdin"],
        cwd=repo.repo,
        env=env,
        inp="\n".join(new).encode(),
        check=False,
    )
    ignored = set(r.stdout.decode().splitlines())
    return [p for p in paths if p not in ignored]


def commit_from_layer(repo, base_sha, upper, is_whiteout, lower):
    """Commit on `base_sha` built from a layer: only the changed files are hashed."""
    adds, dels = [], []
    for dirpath, dirs, files in os.walk(upper):
        for name in files + list(dirs):
            full = Path(dirpath) / name
            rel = str(full.relative_to(upper))
            wh, target = is_whiteout(full, name)
            if wh:
                dels.append(str(Path(rel).parent / target))
            elif full.is_file() and not full.is_symlink():
                adds.append(rel)
    adds = drop_ignored(repo, lower, adds)
    idx = repo.root / f"index-{threading.get_ident()}"
    env = dict(os.environ, GIT_INDEX_FILE=str(idx))
    sh(["git", "read-tree", base_sha], cwd=repo.repo, env=env)
    lines = []
    if adds:
        shas = (
            sh(
                ["git", "hash-object", "-w", "--stdin-paths"],
                cwd=repo.repo,
                inp="\n".join(str(upper / a) for a in adds).encode(),
            )
            .stdout.decode()
            .split()
        )
        for a, h in zip(adds, shas, strict=True):
            mode = "100755" if os.access(upper / a, os.X_OK) else "100644"
            lines.append(f"{mode} {h}\t{a}")
    for d in dels:
        # A deleted directory: all its entries in the index.
        for e in sh(["git", "ls-files", "--", d], cwd=repo.repo, env=env).stdout.decode().splitlines():
            lines.append(f"0 {'0' * 40}\t{e}")
    if lines:
        sh(["git", "update-index", "--index-info"], cwd=repo.repo, env=env, inp="\n".join(lines).encode())
    tree = sh(["git", "write-tree"], cwd=repo.repo, env=env).stdout.decode().strip()
    idx.unlink(missing_ok=True)
    return sh(["git", "commit-tree", tree, "-p", base_sha, "-m", "agent"], cwd=repo.repo).stdout.decode().strip()


class GitWs:
    name = "git"

    def __init__(self, repo, stats):
        self.repo, self.stats = repo, stats

    def create(self, i, sha):
        d = self.repo.root / "ws" / f"{i}-{time.monotonic_ns()}"
        sh(["git", "worktree", "add", "-q", "--detach", str(d), sha], cwd=self.repo.repo)
        return {"path": d, "sha": sha}

    def run(self, ws, cmd, inp=None):
        return sh(cmd, cwd=ws["path"], inp=inp, check=False)

    def changeset(self, ws):
        sh("git add -A", cwd=ws["path"])
        sh(["git", "commit", "-q", "--allow-empty", "-m", "agent"], cwd=ws["path"])
        return sh("git rev-parse HEAD", cwd=ws["path"]).stdout.decode().strip()

    def destroy(self, ws):
        sh(["git", "worktree", "remove", "--force", str(ws["path"])], cwd=self.repo.repo)


class TsrcWs:
    name = "tsrc"

    def __init__(self, repo, stats):
        self.repo, self.stats = repo, stats

    def create(self, i, sha):
        base = self.repo.snapshot(sha, self.stats)
        d = self.repo.root / "ws" / f"{i}-{time.monotonic_ns()}"
        up, mnt = d / "upper", d / "mnt"
        up.mkdir(parents=True)
        mnt.mkdir()
        p = subprocess.Popen([FS, str(base), str(up), str(mnt)], stderr=subprocess.DEVNULL)
        while not os.path.ismount(mnt):
            time.sleep(0.002)
        return {"path": mnt, "upper": up, "lower": base, "proc": p, "sha": sha}

    def run(self, ws, cmd, inp=None):
        return sh(cmd, cwd=ws["path"], inp=inp, check=False)

    def changeset(self, ws):
        def wh(path, name):
            return (name.startswith(".wh."), name[4:])

        return commit_from_layer(self.repo, ws["sha"], ws["upper"], wh, ws["lower"])

    def destroy(self, ws):
        sh(["fusermount3", "-uz", str(ws["path"])], check=False)
        try:
            ws["proc"].wait(timeout=10)
        except subprocess.TimeoutExpired:
            ws["proc"].kill()
            self.stats.add("umount_stuck")
        shutil.rmtree(ws["path"].parent, ignore_errors=True)


class OverlayWs:
    """overlayfs in a user namespace: the mount lives only as long as the command."""

    name = "overlay"

    def __init__(self, repo, stats):
        self.repo, self.stats = repo, stats

    def create(self, i, sha):
        base = self.repo.snapshot(sha, self.stats)
        d = self.repo.root / "ws" / f"{i}-{time.monotonic_ns()}"
        for s in ("upper", "work", "mnt"):
            (d / s).mkdir(parents=True)
        return {"path": d / "mnt", "upper": d / "upper", "work": d / "work", "lower": base, "sha": sha}

    def run(self, ws, cmd, inp=None):
        c = cmd if isinstance(cmd, str) else " ".join(f"'{x}'" for x in cmd)
        m = (
            f"mount -t overlay o -o lowerdir={ws['lower']},upperdir={ws['upper']},"
            f"workdir={ws['work']},userxattr,volatile {ws['path']} && cd {ws['path']} && {c}"
        )
        return sh(["unshare", "-rm", "sh", "-c", m], inp=inp, check=False)

    def changeset(self, ws):
        def wh(path, name):
            st = os.lstat(path)
            return (stat.S_ISCHR(st.st_mode) and st.st_rdev == 0, name)

        return commit_from_layer(self.repo, ws["sha"], ws["upper"], wh, ws["lower"])

    def destroy(self, ws):
        # The kernel creates work/work with mode 000: delete it from the user namespace.
        sh(["unshare", "-r", "rm", "-rf", str(ws["path"].parent)], check=False)


BACKENDS = {"git": GitWs, "tsrc": TsrcWs, "overlay": OverlayWs}


# ---------------------------------------------------------------- simulation


def crates_of(files):
    return sorted({f.split("/")[1] for f in files if f.startswith("crates/") and f.count("/") >= 2})


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("src")
    ap.add_argument("--backend", choices=BACKENDS, required=True)
    ap.add_argument("--agents", type=int, default=4)
    ap.add_argument("--tasks", type=int, default=12)
    ap.add_argument("--batch", type=int, default=1, help="fixed size, or 0 = adaptive batches")
    ap.add_argument("--max-batch", type=int, default=8)
    ap.add_argument("--warm", action="store_true", help="precompile the dependencies before timing")
    ap.add_argument("--think", type=float, default=2.0)
    ap.add_argument("--verify", default="check", help="none | check (real cargo check) | sleep:S (simulated duration)")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--max-attempts", type=int, default=4)
    ap.add_argument("--refresh", action="store_true", help="automatic refresh of the base (overlay)")
    ap.add_argument("--root", default="/tmp/tsrc-sim")
    ap.add_argument("--out")
    a = ap.parse_args()

    if a.refresh and a.backend != "overlay":
        ap.error("--refresh is only implemented for --backend overlay")
    root = Path(a.root) / f"{a.backend}-{int(time.time())}"
    root.mkdir(parents=True)
    stats = Stats()
    repo = Repo(Path(a.src).resolve(), root, a.tasks)
    be = BACKENDS[a.backend](repo, stats)
    env = dict(os.environ, CARGO_TARGET_DIR=str(Path(a.root) / "target"), CARGO_INCREMENTAL="0", RUSTC_WRAPPER="")

    todo = queue.Queue()
    for t in repo.tasks:
        t["attempts"] = 0
        todo.put(t)
    submitted = queue.Queue()
    done = {"merged": 0, "dropped": 0}
    done_lock = threading.Lock()
    finished = threading.Event()

    def settle(t, ok):
        with done_lock:
            done["merged" if ok else "dropped"] += 1
            if done["merged"] + done["dropped"] == len(repo.tasks):
                finished.set()

    def retry(t, why):
        stats.add(f"reject_{why}")
        t["attempts"] += 1
        if t["attempts"] >= a.max_attempts:
            settle(t, False)
        else:
            todo.put(t)

    def agent(i):
        while not finished.is_set():
            try:
                agent_step(i)
            except Exception as e:
                stats.add("agent_error", repr(e)[:200])

    def refresh(ws, before_write):
        """Ageing base (item 1d): if main moved without touching the agent's files, move its
        layer onto the latest snapshot (overlayfs: changing lowerdir is enough)."""
        if not a.refresh:
            return
        cur = repo.current()
        if cur == ws["sha"]:
            return
        if not before_write:
            changed = set(sh(["git", "diff", "--name-only", ws["sha"], cur], cwd=repo.repo).stdout.decode().split())
            mine = {str(p.relative_to(ws["upper"])) for p in ws["upper"].rglob("*") if p.is_file()}
            if changed & mine:
                stats.add("refresh_skipped_overlap")
                return
        ws["lower"] = repo.snapshot(cur, stats)
        ws["sha"] = cur
        stats.add("refresh_before_write" if before_write else "refresh_at_submit")

    def agent_step(i):
        if True:
            try:
                t = todo.get(timeout=0.2)
            except queue.Empty:
                return
            t0 = time.monotonic()
            ws = be.create(i, repo.current())
            stats.add("ws_create_ms", ms(t0))
            # The agent reads and plans, writes, then tests: two halves of thinking around the write.
            time.sleep(a.think / 2)
            refresh(ws, before_write=True)
            t1 = time.monotonic()
            r = be.run(ws, ["git", "apply", "--whitespace=nowarn", "-"], inp=t["patch"])
            stats.add("agent_apply_ms", ms(t1))
            if r.returncode:
                be.destroy(ws)
                retry(t, "agent_apply")
                return
            time.sleep(a.think / 2)
            refresh(ws, before_write=False)
            t2 = time.monotonic()
            cs = be.changeset(ws)
            stats.add("changeset_ms", ms(t2))
            t3 = time.monotonic()
            be.destroy(ws)
            stats.add("ws_destroy_ms", ms(t3))
            submitted.put((t, cs, ws["sha"]))

    def apply_integ(cs):
        return sh(["git", "cherry-pick", "-n", "--allow-empty", cs], cwd=repo.integ, check=False).returncode == 0

    def verify(crates):
        if a.verify == "none" or not crates:
            return True
        t0 = time.monotonic()
        if a.verify.startswith("sleep:"):
            time.sleep(float(a.verify[6:]))
            stats.add("verify_ms", ms(t0))
            return True
        args = ["cargo", "check", "-q", f"-j{a.jobs}"] + sum((["-p", c] for c in crates), [])
        r = subprocess.run(args, cwd=repo.integ, env=env, capture_output=True)
        ok = r.returncode == 0
        if not ok:
            last = r.stderr.decode(errors="replace").strip().splitlines()[-1:]
            stats.add("verify_error", last[0][:200] if last else "?")
        stats.add("verify_ms", ms(t0))
        return ok

    def commit(msg):
        sh(["git", "commit", "-q", "--allow-empty", "-m", msg], cwd=repo.integ)
        with repo.head_lock:
            repo.head = sh("git rev-parse HEAD", cwd=repo.integ).stdout.decode().strip()

    def reset():
        sh("git cherry-pick --quit; git reset -q --hard HEAD && git clean -qfd", cwd=repo.integ, check=False)

    size = {"cur": 2}

    def target_size():
        if a.batch:
            return a.batch
        # Adaptive batches: follow the queue length, capped by a size that doubles after a
        # success and halves after a failure.
        return max(1, min(size["cur"], submitted.qsize() + 1, a.max_batch))

    def integrate(items):
        """Apply, then verify. On failure, bisect down to the faulty changesets."""
        reset()
        applied = []
        for t, cs in items:
            if apply_integ(cs):
                applied.append((t, cs))
            else:
                reset()
                for _, cs2 in applied:
                    apply_integ(cs2)
                retry(t, "conflict")
        if not applied:
            return True
        if verify(crates_of(sum((t["files"] for t, _ in applied), []))):
            commit(" ".join(t["id"] for t, _ in applied))
            for t, _ in applied:
                settle(t, True)
            return True
        reset()
        if len(applied) == 1:
            retry(applied[0][0], "verify")
            return False
        stats.add("bisect")
        mid = len(applied) // 2
        integrate(applied[:mid])
        integrate(applied[mid:])
        return False

    def merge_queue():
        while not finished.is_set():
            try:
                batch = [submitted.get(timeout=0.2)]
            except queue.Empty:
                continue
            want = target_size()
            while len(batch) < want:
                try:
                    batch.append(submitted.get_nowait())
                except queue.Empty:
                    break
            stats.add("batch_size", len(batch))
            stats.add("staleness", sum(1 for _, _, sha in batch if sha != repo.current()))
            ok = integrate([(t, cs) for t, cs, _ in batch])
            if not ok:
                stats.add("batch_fail")
            size["cur"] = min(a.max_batch, size["cur"] * 2) if ok else max(1, size["cur"] // 2)

    if a.warm and a.verify == "check":
        crates = crates_of(sum((t["files"] for t in repo.tasks), []))
        t0 = time.monotonic()
        subprocess.run(
            ["cargo", "check", "-q", f"-j{a.jobs}"] + sum((["-p", c] for c in crates), []),
            cwd=repo.integ,
            env=env,
            capture_output=True,
        )
        print(f"warm-up: {ms(t0) / 1000:.0f} s", flush=True)

    t_start = time.monotonic()
    threads = [threading.Thread(target=agent, args=(i,), daemon=True) for i in range(a.agents)]
    threads.append(threading.Thread(target=merge_queue, daemon=True))
    for th in threads:
        th.start()
    finished.wait()
    wall = time.monotonic() - t_start
    for th in threads:
        th.join(timeout=5)

    def avg(k):
        v = stats.v.get(k, [])
        return round(sum(v) / len(v), 1) if v else 0

    res = {
        "backend": a.backend,
        "agents": a.agents,
        "tasks": a.tasks,
        "batch": a.batch,
        "think_s": a.think,
        "verify": a.verify,
        "wall_s": round(wall, 1),
        "merged": done["merged"],
        "dropped": done["dropped"],
        "merged_per_min": round(done["merged"] / wall * 60, 2),
        "reject_agent_apply": len(stats.v.get("reject_agent_apply", [])),
        "reject_conflict": len(stats.v.get("reject_conflict", [])),
        "reject_verify": len(stats.v.get("reject_verify", [])),
        "batch_fail": len(stats.v.get("batch_fail", [])),
        "bisect": len(stats.v.get("bisect", [])),
        "refresh": a.refresh,
        "refresh_before_write": len(stats.v.get("refresh_before_write", [])),
        "refresh_at_submit": len(stats.v.get("refresh_at_submit", [])),
        "refresh_skipped_overlap": len(stats.v.get("refresh_skipped_overlap", [])),
        "stale_at_submit": sum(stats.v.get("staleness", [])),
        "ws_create_ms": avg("ws_create_ms"),
        "ws_destroy_ms": avg("ws_destroy_ms"),
        "agent_apply_ms": avg("agent_apply_ms"),
        "changeset_ms": avg("changeset_ms"),
        "snapshot_ms": avg("snapshot_ms"),
        "verify_ms": avg("verify_ms"),
        "avg_batch": avg("batch_size"),
        "vcs_overhead_ms_per_task": round(avg("ws_create_ms") + avg("ws_destroy_ms") + avg("changeset_ms"), 1),
        "agent_errors": stats.v.get("agent_error", [])[:3],
        "verify_errors": sorted(set(stats.v.get("verify_error", [])))[:3],
        "umount_stuck": len(stats.v.get("umount_stuck", [])),
    }
    print(json.dumps(res))
    if a.out:
        with open(a.out, "a") as f:
            f.write(json.dumps(res) + "\n")
    sh(f"git -C {repo.repo} worktree prune", check=False)
    sh(["unshare", "-r", "rm", "-rf", str(root)], check=False)


if __name__ == "__main__":
    main()

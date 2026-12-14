#!/usr/bin/env python3
"""Real coding agents on a repository with a real build: plain Git worktrees against ws.sh workspaces.

Both modes keep the best integration measured in bench 0011: each agent integrates its own work with a script that
takes a lock, rebases on main (with Git's `merge=union` on the source files), runs the tests and moves main forward.
Only the workspace differs:

  git-sccache  One worktree per agent, its own target/ directory, and a shared sccache warmed beforehand: the strong
               do-it-yourself baseline.
  ws-layers    One ws.sh workspace per agent (overlayfs, real .git, same path for every agent), with a write layer
               over one warm, shared build output (bench 0006).

Usage: real_agents_build.py --mode git-sccache|ws-layers [--project fd|tmrw] [--agents N] [--tasks K]
                             [--out results.jsonl]
Environment: TSRC_AGENT_CMD (default: sam-claude), the CLI used to run an agent.
"""

import argparse
import json
import os
import queue
import subprocess
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
WORK = "/tmp/tsrc-work"
# fd: a medium Rust project (bench 0012). tmrw: Tomorrow Code, a Cargo workspace of 19 crates, from a frozen mirror.
PROJECTS = {
    "fd": {
        "root": Path("/tmp/tsrc-rs"),
        "upstream": "https://github.com/sharkdp/fd",
        "test": "cargo test -q",
        "file": "src/filesystem.rs",
        "about": "fd, a Rust command-line tool",
    },
    "tmrw": {
        "root": Path("/tmp/tsrc-tmrw"),
        "upstream": "/tmp/tsrc-src.git",
        "test": "cargo test -q -p tmrw-policy --lib",
        "file": "crates/tmrw-policy/src/path.rs",
        "about": "Tomorrow Code, a Rust workspace of many crates",
    },
}

TASKS = [
    (
        "path_depth",
        "pub fn path_depth(path: &Path) -> usize: the number of normal components (ignore `.`, root and "
        "prefixes; `..` counts as a component).",
    ),
    (
        "has_hidden_component",
        "pub fn has_hidden_component(path: &Path) -> bool: true if any normal component starts with a dot.",
    ),
    (
        "common_prefix",
        "pub fn common_prefix(a: &Path, b: &Path) -> PathBuf: the longest shared leading sequence of components.",
    ),
    (
        "extension_lowercase",
        "pub fn extension_lowercase(path: &Path) -> Option<String>: the extension, lowercased, or None.",
    ),
    (
        "is_same_or_child",
        "pub fn is_same_or_child(parent: &Path, child: &Path) -> bool: true if child equals parent "
        "or lies under it, comparing components (no filesystem access).",
    ),
    (
        "file_stem_string",
        "pub fn file_stem_string(path: &Path) -> Option<String>: the file stem as an owned String, "
        "or None if absent or not valid UTF-8.",
    ),
    ("to_unix_string", "pub fn to_unix_string(path: &Path) -> String: the path with every separator written as `/`."),
    (
        "split_extension",
        "pub fn split_extension(name: &str) -> (&str, Option<&str>): split at the last dot, except a "
        'leading dot (".bashrc" has no extension).',
    ),
]

PROMPT = """You are working on {about}, in the current directory.

Task: add a new helper function to {file}.
{spec}

Requirements:
- Implement it in {file}, next to the other helpers, with `#[allow(dead_code)]` since nothing calls it yet.
- Add unit tests for it in the existing `mod tests` of {file}.
- Run the tests: {test}  They must pass.
- When they pass, commit your change (git add -A; git commit -m "Add {name}").
- Then integrate it into main by running: {integrate}
  If it reports a rebase conflict, resolve it (keep both sides' functions and tests), `git add` the files,
  `git rebase --continue`, and run the integrate command again until it prints INTEGRATED.
Work without asking questions. Keep the change minimal and focused on this one function."""

INTEGRATE_SH = """#!/usr/bin/env bash
# Integrate the current branch into main: rebase, test, fast-forward main. Serialized by a lock.
set -uo pipefail
exec 9>"{lock}"; flock 9
if [ -d "$(git rev-parse --git-path rebase-merge)" ] || [ -d "$(git rev-parse --git-path rebase-apply)" ]; then
  echo "A rebase is in progress: resolve it and run git rebase --continue first."; exit 1
fi
git rebase main || {{
  echo "REBASE CONFLICT: resolve, git add, git rebase --continue, then run this again."; exit 1
}}
{test} >/dev/null 2>&1 || {{ echo "TESTS FAIL after rebase: fix, commit, then run this again."; exit 1; }}
git update-ref refs/heads/main HEAD && echo INTEGRATED
"""


def sh(cmd, cwd=None, check=True, env=None):
    r = subprocess.run(cmd, cwd=cwd, shell=isinstance(cmd, str), capture_output=True, text=True, env=env)
    if check and r.returncode:
        raise RuntimeError(f"{cmd}: {r.stderr[-400:]}")
    return r


def agent_cmd(prompt, model, max_turns, integrate):
    base = os.environ.get("TSRC_AGENT_CMD", "sam-claude").split()
    allowed = ["Read", "Edit", "Write", "Glob", "Grep", "Bash(git:*)", "Bash(cargo:*)", f"Bash({integrate}:*)"]
    return base + [
        "-p",
        prompt,
        "--output-format",
        "json",
        "--model",
        model,
        "--permission-mode",
        "default",
        "--allowedTools",
        *allowed,
        "--max-turns",
        str(max_turns),
    ]


def parse_usage(stdout):
    try:
        d = json.loads(stdout.strip().splitlines()[-1])
        return {
            "cost": d.get("total_cost_usd") or 0,
            "turns": d.get("num_turns") or 0,
            "error": bool(d.get("is_error")),
        }
    except (ValueError, IndexError):
        return {"cost": 0, "turns": 0, "error": True}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", choices=["git-sccache", "ws-layers"], required=True)
    ap.add_argument("--project", choices=sorted(PROJECTS), default="fd")
    ap.add_argument("--agents", type=int, default=4)
    ap.add_argument("--tasks", type=int, default=8)
    ap.add_argument("--model", default="sonnet")
    ap.add_argument("--max-turns", type=int, default=60)
    ap.add_argument("--max-attempts", type=int, default=2)
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--timeout-min", type=int, default=120)
    ap.add_argument(
        "--tsrc",
        help="path to the tsrc binary: use `tsrc ws` and `tsrc integrate` instead of the "
        "ws.sh prototype and the integration script",
    )
    ap.add_argument("--out")
    a = ap.parse_args()
    proj = PROJECTS[a.project]
    ROOT, UPSTREAM, TEST, FILE = proj["root"], proj["upstream"], proj["test"], proj["file"]

    run = ROOT / f"{a.mode}-{int(time.time())}"
    run.mkdir(parents=True)
    src = ROOT / "src"
    if not src.exists():
        sh(["git", "clone", "-q", UPSTREAM, str(src)])
    repo = run / "repo.git"
    sh(["git", "clone", "-q", "--bare", str(src), str(repo)])
    sh(["git", "-C", str(repo), "branch", "-f", "main", "HEAD"])
    (repo / "info").mkdir(exist_ok=True)
    (repo / "info" / "attributes").write_text("*.rs merge=union\n")
    main_wt = run / "main"
    sh(["git", "-C", str(repo), "worktree", "add", "-q", str(main_wt), "main"])
    if a.tsrc:
        # The project declares its verification; tsrc integrate does the rest. Union merges stay in info/attributes,
        # as in the script, so both integrations merge the same way.
        ws_cmd, integrate = [a.tsrc, "ws"], f"{a.tsrc} integrate"
        (main_wt / "tsrc.toml").write_text(f'[verify]\ncommand = "{TEST}"\n')
        sh(
            "git add tsrc.toml && git -c user.name=bench -c user.email=bench@localhost commit -qm 'Add tsrc.toml'",
            cwd=main_wt,
        )
    else:
        ws_cmd, integrate = [str(HERE / "ws.sh")], run / "integrate.sh"
        integrate.write_text(INTEGRATE_SH.format(lock=run / "merge.lock", test=TEST))
        integrate.chmod(0o755)

    def create_cmd(ws, base, snap):
        # ws.sh keeps the prototype's arguments; tsrc takes the workspace first.
        if a.tsrc:
            return [*ws_cmd, "create", str(ws), base, "--repo", str(repo), "--snapshot", str(snap)]
        return [*ws_cmd, "create", str(repo), base, str(snap), str(ws)]

    env = dict(
        os.environ,
        CARGO_BUILD_JOBS=str(a.jobs),
        CARGO_INCREMENTAL="0",
        GIT_AUTHOR_NAME="agent",
        GIT_AUTHOR_EMAIL="agent@localhost",
        GIT_COMMITTER_NAME="agent",
        GIT_COMMITTER_EMAIL="agent@localhost",
    )
    t_seed = time.monotonic()
    if a.mode == "git-sccache":
        # A private sccache server, warmed by one build: never the machine's shared one.
        env.update(RUSTC_WRAPPER="sccache", SCCACHE_SERVER_PORT="4301", SCCACHE_DIR=str(run / "sccache"))
        sh(["sccache", "--stop-server"], env=env, check=False)
        sh(["sccache", "--start-server"], env=env)
        sh(f"{TEST} --no-run", cwd=main_wt, env=env)
    else:
        env.update(RUSTC_WRAPPER="", CARGO_TARGET_DIR=f"{WORK}/target")
        base = sh(["git", "-C", str(repo), "rev-parse", "main"]).stdout.strip()
        snap = run / f"snap-{base[:12]}"
        snap.mkdir()
        sh(f"git -C {repo} archive {base} | tar -x -C {snap}")
        sh(create_cmd(run / "seed", base, snap), env=env)
        sh([*ws_cmd, "run", str(run / "seed"), *TEST.split(), "--no-run"], env=env)
        (run / "seed" / "u" / "target").rename(run / "warm")
        env["TSRC_LAYERS"] = f"target={run / 'warm'}"
    seed_s = time.monotonic() - t_seed

    todo = queue.Queue()
    for name, spec in TASKS[: a.tasks]:
        todo.put({"name": name, "spec": spec, "attempts": 0})
    lk, snap_lock, done = threading.Lock(), threading.Lock(), threading.Event()
    stats = {
        "sessions": 0,
        "cost": 0.0,
        "turns": 0,
        "errors": 0,
        "integrated": [],
        "dropped": [],
        "requeued": 0,
        "harness_errors": [],
    }

    def settle(t, ok):
        with lk:
            (stats["integrated"] if ok else stats["dropped"]).append(t["name"])
            if len(stats["integrated"]) + len(stats["dropped"]) == a.tasks:
                done.set()

    def landed(t):
        r = sh(["git", "-C", str(repo), "show", f"main:{FILE}"], check=False)
        return f"fn {t['name']}" in r.stdout

    def attempt(t):
        t["attempts"] += 1
        prompt = PROMPT.format(
            about=proj["about"], file=FILE, spec=t["spec"], test=TEST, name=t["name"], integrate=integrate
        )
        cmd = agent_cmd(prompt, a.model, a.max_turns, integrate)
        if a.mode == "git-sccache":
            wt = run / f"wt-{t['name']}-{t['attempts']}"
            sh(
                [
                    "git",
                    "-C",
                    str(repo),
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    f"agent/{t['name']}-{t['attempts']}",
                    str(wt),
                    "main",
                ]
            )
            r = subprocess.run(cmd, cwd=wt, capture_output=True, text=True, env=env)
        else:
            base = sh(["git", "-C", str(repo), "rev-parse", "main"]).stdout.strip()
            snap = run / f"snap-{base[:12]}"
            with snap_lock:
                if not snap.exists():
                    tmp = run / f".snap-{base[:12]}"
                    tmp.mkdir()
                    sh(f"git -C {repo} archive {base} | tar -x -C {tmp}")
                    tmp.rename(snap)
            ws = run / f"ws-{t['name']}-{t['attempts']}"
            sh(create_cmd(ws, base, snap), env=env)
            r = subprocess.run([*ws_cmd, "run", str(ws), *cmd], capture_output=True, text=True, env=env)
        u = parse_usage(r.stdout)
        with lk:
            stats["sessions"] += 1
            stats["cost"] += u["cost"]
            stats["turns"] += u["turns"]
            stats["errors"] += u["error"]
        if landed(t):
            settle(t, True)
        elif t["attempts"] < a.max_attempts:
            with lk:
                stats["requeued"] += 1
            todo.put(t)
        else:
            settle(t, False)

    def worker():
        while not done.is_set():
            try:
                t = todo.get(timeout=1)
            except queue.Empty:
                continue
            try:
                attempt(t)
            except Exception as e:  # record, then retry or drop: never lose the task
                with lk:
                    stats["harness_errors"].append(f"{t['name']}: {e!r}"[:200])
                (todo.put(t) if t["attempts"] < a.max_attempts else settle(t, False))

    t0 = time.monotonic()
    threads = [threading.Thread(target=worker, daemon=True) for _ in range(a.agents)]
    for th in threads:
        th.start()
    done.wait(timeout=a.timeout_min * 60)
    wall = time.monotonic() - t0
    sh("git reset -q --hard main", cwd=main_wt, check=False)
    final_ok = (
        sh(
            TEST,
            cwd=main_wt,
            env={**env, "CARGO_TARGET_DIR": str(run / "final-target"), "RUSTC_WRAPPER": ""},
            check=False,
        ).returncode
        == 0
    )
    if a.mode == "git-sccache":
        sh(["sccache", "--stop-server"], env=env, check=False)
    disk = sh(f"du -sm {run} | cut -f1", check=False).stdout.strip()
    res = {
        "project": a.project,
        "mode": a.mode,
        "impl": "tsrc" if a.tsrc else "prototype",
        "agents": a.agents,
        "tasks": a.tasks,
        "model": a.model,
        "seed_min": round(seed_s / 60, 1),
        "wall_min": round(wall / 60, 1),
        "integrated": len(stats["integrated"]),
        "dropped": stats["dropped"],
        "sessions": stats["sessions"],
        "requeued": stats["requeued"],
        "agent_errors": stats["errors"],
        "turns": stats["turns"],
        "cost_usd_equiv": round(stats["cost"], 2),
        "final_main_tests_pass": final_ok,
        "disk_mb": disk,
        "harness_errors": stats["harness_errors"],
    }
    print(json.dumps(res))
    if a.out:
        with open(a.out, "a") as f:
            f.write(json.dumps(res) + "\n")


if __name__ == "__main__":
    main()

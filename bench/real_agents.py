#!/usr/bin/env python3
"""Real coding agents on a real repository: plain Git worktrees against tomorrow-source workspaces.

N agents (Claude Code in headless mode) work through the same task list on more-itertools.

  git   One worktree per agent. Each agent integrates its own work: rebase on main, run the tests,
        move main forward, under a lock (the usual do-it-yourself setup).
  tsrc  One ws.sh workspace per agent (overlayfs, real .git, same path for every agent). The agent
        only implements, tests and commits; a merge queue integrates (cherry-pick, adaptive batches,
        bisection) and sends a conflicting or failing change back to an agent.

Usage: real_agents.py --mode git|tsrc [--agents N] [--tasks K] [--model sonnet] [--out results.jsonl]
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
ROOT = Path("/tmp/tsrc-real")
UPSTREAM = "https://github.com/more-itertools/more-itertools"
PY = ROOT / "venv" / "bin" / "python"
TEST = f"PYTHONPATH=. {PY} -m pytest -q -x tests"

TASKS = [
    ("every_other", "every_other(iterable, start=0): yield every second item, starting at index `start` (0 or 1)."),
    ("pad_to_multiple", "pad_to_multiple(iterable, n, fillvalue=None): yield the items, then `fillvalue` until "
                        "the total count is a multiple of n (n >= 1, ValueError otherwise)."),
    ("dedupe_by", "dedupe_by(iterable, key): yield items whose key(item) has not been seen before, keeping the "
                  "first occurrence (keys may be unhashable: fall back to a list)."),
    ("split_every_nth", "split_every_nth(iterable, n): yield lists, starting a new list after every n-th item; "
                        "the last list may be shorter; ValueError if n < 1."),
    ("alternating_sum", "alternating_sum(iterable): return a0 - a1 + a2 - a3 + ... (0 for an empty iterable)."),
    ("take_until", "take_until(predicate, iterable): yield items up to and including the first item for which "
                   "predicate is true, then stop."),
    ("first_duplicate", "first_duplicate(iterable, default=None, key=None): return the first item whose "
                        "key has already been seen, or `default` if there is none."),
    ("cumulative_product", "cumulative_product(iterable, initial=None): yield running products, like "
                           "itertools.accumulate with multiplication; if initial is given, yield it first."),
]

PROMPT = """You are working on the Python library more-itertools, in the current directory.

Task: add a new public function to more_itertools.
{spec}

Requirements:
- Implement it in more_itertools/more.py and add its name to __all__ in that file (keep the list sorted).
- Add its type stub in more_itertools/more.pyi.
- Add it to docs/api.rst, in the section that fits best.
- Add tests in tests/test_more.py (a new TestCase class).
- Run the test suite: {test}  It must pass.
{finish}
Work without asking questions. Keep the change minimal and focused on this one function."""

FINISH_GIT = """- When the tests pass, commit your change (git add -A; git commit -m "Add {name}").
- Then integrate it into main by running: {integrate}
  If it reports a rebase conflict, resolve it (keep both sides' functions), `git add` the files,
  `git rebase --continue`, run the tests, and run the integrate command again until it prints INTEGRATED."""

FINISH_TSRC = """- When the tests pass, commit your change (git add -A; git commit -m "Add {name}").
  Do not push or merge: a merge queue integrates your commit."""

RETRY_TSRC = """
Note: a previous attempt at this task (commit {sha}) could not be integrated: {why}.
Start from the current code, which already contains other functions added meanwhile; you may reuse the
previous attempt with `git cherry-pick {sha}` and resolve any conflict (keep both sides' functions)."""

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


def sh(cmd, cwd=None, check=True, inp=None):
    r = subprocess.run(cmd, cwd=cwd, shell=isinstance(cmd, str), capture_output=True, text=True, input=inp)
    if check and r.returncode:
        raise RuntimeError(f"{cmd}: {r.stderr[-400:]}")
    return r


def setup(run):
    """A local base: upstream at a fixed commit, minus AGENTS.md (its contribution rules target real PRs)."""
    src = ROOT / "src"
    if not src.exists():
        sh(["git", "clone", "-q", UPSTREAM, str(src)])
    if not PY.exists():
        sh(["python3", "-m", "venv", str(ROOT / "venv")])
        sh([str(PY), "-m", "pip", "install", "-q", "pytest"])
    run.mkdir(parents=True)
    sh(["git", "clone", "-q", "--bare", str(src), str(run / "repo.git")])
    # Whatever upstream calls its default branch, the bench calls it main.
    sh(["git", "-C", str(run / "repo.git"), "branch", "-f", "main", "HEAD"])
    work = run / "main"
    sh(["git", "-C", str(run / "repo.git"), "worktree", "add", "-q", str(work), "main"])
    sh("git rm -q AGENTS.md && git -c user.name=bench -c user.email=bench@localhost commit -qm 'bench: base'",
       cwd=work, check=False)
    return work


def agent_cmd(prompt, model, max_turns, integrate=None):
    """Headless agent with an explicit allowlist: file tools, git, the test command and, in git mode, the
    integration script. Anything else is refused without a prompt; nothing runs with bypassed permissions."""
    base = os.environ.get("TSRC_AGENT_CMD", "sam-claude").split()
    allowed = ["Read", "Edit", "Write", "Glob", "Grep", "Bash(git:*)", f"Bash(PYTHONPATH=. {PY}:*)"]
    if integrate:
        allowed.append(f"Bash({integrate}:*)")
    return base + ["-p", prompt, "--output-format", "json", "--model", model, "--permission-mode", "default",
                   "--allowedTools", *allowed, "--max-turns", str(max_turns)]


def parse_usage(stdout):
    try:
        d = json.loads(stdout.strip().splitlines()[-1])
        return {"cost": d.get("total_cost_usd") or 0, "turns": d.get("num_turns") or 0,
                "error": bool(d.get("is_error")), "api_ms": d.get("duration_api_ms") or 0}
    except (ValueError, IndexError):
        return {"cost": 0, "turns": 0, "error": True, "api_ms": 0}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--mode", choices=["git", "tsrc"], required=True)
    ap.add_argument("--agents", type=int, default=2)
    ap.add_argument("--tasks", type=int, default=2)
    ap.add_argument("--model", default="sonnet")
    ap.add_argument("--max-turns", type=int, default=60)
    ap.add_argument("--max-attempts", type=int, default=3)
    ap.add_argument("--out")
    a = ap.parse_args()

    run = ROOT / f"{a.mode}-{int(time.time())}"
    main_wt = setup(run)
    repo = run / "repo.git"
    lock = run / "merge.lock"
    integrate = run / "integrate.sh"
    integrate.write_text(INTEGRATE_SH.format(lock=lock, test=TEST))
    integrate.chmod(0o755)
    env_git = {"GIT_AUTHOR_NAME": "agent", "GIT_AUTHOR_EMAIL": "agent@localhost",
               "GIT_COMMITTER_NAME": "agent", "GIT_COMMITTER_EMAIL": "agent@localhost"}
    os.environ.update(env_git)

    todo = queue.Queue()
    for name, spec in TASKS[:a.tasks]:
        todo.put({"name": name, "spec": spec, "attempts": 0, "retry": None})
    submitted = queue.Queue()
    lock_stats = threading.Lock()
    stats = {"sessions": 0, "cost": 0.0, "turns": 0, "errors": 0, "integrated": [], "dropped": [],
             "requeued": 0, "batches": [], "queue_test_s": 0.0}
    done = threading.Event()

    def settle(task, ok):
        with lock_stats:
            (stats["integrated"] if ok else stats["dropped"]).append(task["name"])
            if len(stats["integrated"]) + len(stats["dropped"]) == a.tasks:
                done.set()

    def run_agent(cmd, cwd=None):
        r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
        u = parse_usage(r.stdout)
        with lock_stats:
            stats["sessions"] += 1
            stats["cost"] += u["cost"]
            stats["turns"] += u["turns"]
            stats["errors"] += u["error"]
        return u

    def head(path):
        return sh(["git", "rev-parse", "HEAD"], cwd=path).stdout.strip()

    def main_sha():
        return sh(["git", "-C", str(repo), "rev-parse", "main"]).stdout.strip()

    def worker(i):
        while not done.is_set():
            try:
                t = todo.get(timeout=1)
            except queue.Empty:
                continue
            t["attempts"] += 1
            if a.mode == "git":
                wt = run / f"wt-{t['name']}-{t['attempts']}"
                sh(["git", "-C", str(repo), "worktree", "add", "-q", "-b", f"agent/{t['name']}-{t['attempts']}",
                    str(wt), "main"])
                finish = FINISH_GIT.format(name=t["name"], integrate=integrate)
                run_agent(agent_cmd(PROMPT.format(spec=t["spec"], test=TEST, finish=finish), a.model,
                                    a.max_turns, integrate=integrate), cwd=wt)
                # Integrated if main now contains the agent's last commit.
                ok = sh(["git", "merge-base", "--is-ancestor", "HEAD", "main"], cwd=wt, check=False).returncode == 0 \
                    and head(wt) != sh(["git", "rev-parse", "main@{1}"], cwd=wt, check=False).stdout.strip()
                ok = ok and t["name"] in sh(["git", "-C", str(repo), "show", "main:more_itertools/more.py"]).stdout
                if ok:
                    settle(t, True)
                elif t["attempts"] < a.max_attempts:
                    with lock_stats:
                        stats["requeued"] += 1
                    todo.put(t)
                else:
                    settle(t, False)
            else:
                ws = run / f"ws-{t['name']}-{t['attempts']}"
                base = main_sha()
                snap = run / f"snap-{base[:12]}"
                if not snap.exists():
                    snap.mkdir()
                    sh(f"git -C {repo} archive {base} | tar -x -C {snap}")
                sh([str(HERE / "ws.sh"), "create", str(repo), base, str(snap), str(ws)])
                retry = RETRY_TSRC.format(**t["retry"]) if t["retry"] else ""
                prompt = PROMPT.format(spec=t["spec"], test=TEST, finish=FINISH_TSRC.format(name=t["name"])) + retry
                run_agent([str(HERE / "ws.sh"), "run", str(ws)] + agent_cmd(prompt, a.model, a.max_turns))
                sha = (ws / "git" / "HEAD").read_text().strip()
                if sha == base:
                    t["retry"] = None
                    (todo.put(t) if t["attempts"] < a.max_attempts else settle(t, False))
                else:
                    submitted.put((t, sha))

    def queue_loop():
        size = 2
        while not done.is_set():
            try:
                batch = [submitted.get(timeout=1)]
            except queue.Empty:
                continue
            while len(batch) < max(1, min(size, submitted.qsize() + 1)):
                batch.append(submitted.get_nowait())
            stats["batches"].append(len(batch))
            ok = integrate_batch(batch)
            size = min(8, size * 2) if ok else max(1, size // 2)

    def reset():
        sh("git cherry-pick --abort; git reset -q --hard main; git clean -qfd", cwd=main_wt, check=False)

    def tests_pass():
        t0 = time.monotonic()
        ok = sh(TEST, cwd=main_wt, check=False).returncode == 0
        stats["queue_test_s"] += time.monotonic() - t0
        return ok

    def send_back(t, sha, why):
        with lock_stats:
            stats["requeued"] += 1
        t["retry"] = {"sha": sha, "why": why}
        (todo.put(t) if t["attempts"] < a.max_attempts else settle(t, False))

    def integrate_batch(batch):
        reset()
        applied = []
        for t, sha in batch:
            if sh(["git", "cherry-pick", "--allow-empty", sha], cwd=main_wt, check=False).returncode:
                sh("git cherry-pick --abort", cwd=main_wt, check=False)
                send_back(t, sha, "it conflicted with changes integrated meanwhile")
            else:
                applied.append((t, sha))
        if not applied:
            return True
        if tests_pass():
            for t, _ in applied:
                settle(t, True)
            return True
        if len(applied) == 1:
            reset()
            send_back(applied[0][0], applied[0][1], "the test suite failed once it was combined with main")
            return False
        reset()
        mid = len(applied) // 2
        integrate_batch(applied[:mid])
        integrate_batch(applied[mid:])
        return False

    t0 = time.monotonic()
    threads = [threading.Thread(target=worker, args=(i,), daemon=True) for i in range(a.agents)]
    if a.mode == "tsrc":
        threads.append(threading.Thread(target=queue_loop, daemon=True))
    for th in threads:
        th.start()
    done.wait()
    wall = time.monotonic() - t0
    reset()
    final_ok = tests_pass()
    res = {"mode": a.mode, "agents": a.agents, "tasks": a.tasks, "model": a.model,
           "wall_min": round(wall / 60, 1), "integrated": len(stats["integrated"]), "dropped": stats["dropped"],
           "integrated_per_hour": round(len(stats["integrated"]) / wall * 3600, 1),
           "sessions": stats["sessions"], "requeued": stats["requeued"], "agent_errors": stats["errors"],
           "turns": stats["turns"], "cost_usd_equiv": round(stats["cost"], 2),
           "final_main_tests_pass": final_ok, "batches": stats["batches"],
           "queue_test_min": round(stats["queue_test_s"] / 60, 1)}
    print(json.dumps(res))
    if a.out:
        with open(a.out, "a") as f:
            f.write(json.dumps(res) + "\n")


if __name__ == "__main__":
    main()

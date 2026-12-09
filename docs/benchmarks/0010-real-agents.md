# Bench 0010 — real agents: plain Git worktrees against tomorrow-source

Date: 2026-12-09. `bench/real_agents.py`, raw results in `bench/results/0010.jsonl`.

Setup: Claude Code agents (Sonnet, headless, tool allowlist) on more-itertools. Each of 8 tasks adds one public
function with its stub, docs entry and tests, so every task touches the same five files (`more.py` and its
`__all__`, `more.pyi`, `docs/api.rst`, `tests/test_more.py`). The test suite takes about 26 s.

- **git**: one worktree per agent; each agent integrates its own work with a script that takes a lock, rebases on
  `main`, runs the tests and moves `main` forward. On a rebase conflict, the agent resolves it in the same session.
- **tsrc**: one `ws.sh` workspace per agent; the agent implements, tests and commits; a merge queue cherry-picks
  onto `main` with adaptive batches and bisection. A change that conflicts, or fails the tests once combined, is
  sent back to an agent: a new session in a fresh workspace, told which commit to reuse.

| Mode | Agents × tasks | Integrated | Wall | Integrated/hour | Agent sessions | Sent back | Turns | Cost (API equivalent) | Queue test time |
|------|----------------|------------|------|-----------------|----------------|-----------|-------|-----------------------|-----------------|
| git  | 2 × 2 | 2/2 | 1.8 min | 65.8 | 2  | 0 | 29  | $0.26 | – |
| tsrc | 2 × 2 | 2/2 | 1.9 min | 62.3 | 2  | 0 | 40  | $0.40 | 1.3 min |
| git  | 4 × 8 | **8/8** | 7.1 min | **67.6** | **8** | **0** | **187** | **$1.27** | – |
| tsrc | 4 × 8 | 7/8 | 6.6 min | 63.3 | 13 | 6 | 213 | $1.54 | 4.3 min |

`main` passes its tests at the end of every run.

## What it shows

**In this setup, tomorrow-source loses.** It integrates fewer tasks (7 of 8: `first_duplicate` was dropped after
three attempts), needs 13 agent sessions instead of 8, and costs about 20% more. The do-it-yourself Git setup
integrates every task with no session wasted.

The cause is structural, not noise (0 against 6 changes sent back):

- **Every task conflicts with the others**, because they all append to the same lists and files. That is typical
  of real work on a shared codebase.
- **In Git mode, the agent resolves its conflict in the session that wrote the code**, with all its context, for a
  few extra turns.
- **In tsrc mode, a conflict found by the queue costs a whole new session**: a fresh agent must rediscover the task,
  reread the code and redo the work. Two tasks needed three sessions each.
- **The queue re-runs the tests the agent already ran** (4.3 min of queue tests): a safety cost that buys nothing
  when the agent integrates onto an up-to-date `main` anyway.

The workspaces themselves are not at fault: their cost is negligible next to minutes of agent work, as earlier
benchmarks predicted. **What fails is the integration model**: taking conflict resolution away from the agent that
holds the context.

## Consequences for the design

1. **Conflicts are resolved by the agent that wrote the change, in its session.** Before submitting, the agent
   brings its workspace up to date (`tsrc sync`: refresh the base, replay its commits, hand it any conflict), runs
   the tests, then submits. The queue should almost never see a conflict.
2. **Trivial conflicts are resolved without an agent**: additions on both sides of the same list or file (union
   merge, as Git's `merge=union` attribute does) cover most of this benchmark's conflicts.
3. **The queue verifies combinations, not single changes it already knows are green**: skip the re-run when a
   change was tested on the exact `main` it lands on.
4. Sending a change back to a new session stays the last resort.

## Limits

One run per configuration, one repository, one model, small tasks of a few minutes each. The pilot rows (2 × 2)
have no possible conflict and only show that both setups work.

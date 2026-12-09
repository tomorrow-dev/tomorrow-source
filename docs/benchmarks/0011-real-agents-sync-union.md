# Bench 0011 — real agents: in-session sync, union merges, and the honest baseline

Date: 2026-12-09. `bench/real_agents.py`, raw results in `bench/results/0011.jsonl`. Same setup as bench 0010:
4 Claude Code agents (Sonnet), 8 tasks on more-itertools that all touch the same five files.

Changes after bench 0010:

- **tsrc v2**: the agent runs `sync.sh` before submitting (rebase on `main`, resolve conflicts in its own session,
  run the tests, record the tested commit). The queue fast-forwards a change tested on the exact `main`, merges
  additive conflicts with a union merge, and only then sends a change back.
- **git-union**: the do-it-yourself Git baseline, given the same union trick through Git's own `merge=union`
  attribute on `*.py`, `*.pyi` and `*.rst`.

| Mode | Runs | Integrated | Wall (min) | Turns | Cost (API equivalent) | Sessions |
|------|------|------------|------------|-------|-----------------------|----------|
| git | 2 | 8/8, 8/8 | 7.1, 10.3 | 187, 242 | $1.27, $1.73 | 8, 8 |
| tsrc v1 (bench 0010) | 1 | 7/8 | 6.6 | 213 | $1.54 | 13 |
| tsrc v2 | 3 | 8/8 ×3 | 7.5, 5.3, 4.9 | 175, 182, 196 | $1.22, $1.28, $1.38 | 8, 9, 9 |
| **git-union** | 2 | 8/8, 8/8 | **6.1, 5.2** | **142, 135** | **$1.15, $1.28** | 8, 9 |

Means: git 8.7 min, 215 turns, $1.50; tsrc v2 5.9 min, 184 turns, $1.29; git-union 5.7 min, 139 turns, $1.22.

## What it shows

- **The fixes work**: tsrc v2 lands every task, sends almost nothing back (0 to 1 change per run against 6), and
  beats plain Git by about a quarter on time and a seventh on cost.
- **But the gain comes from the union merge, not from tomorrow-source.** Given the same trick, plain Git worktrees
  match tsrc v2 on time and cost, and use about 25% fewer turns: the sync step and the queue add work for the agent
  that a single self-integration script does not.
- On a small repository with no build step, **plain Git worktrees, a lock and `merge=union` are the best setup
  measured so far.** tomorrow-source's workspaces bring nothing here: checkouts are cheap and there is nothing to
  build.

## What to test next

The regime this project targets is the one this benchmark leaves out: **repositories with a real build**, where every
worktree pays a cold build and tomorrow-source's layered build artifacts (6× faster in bench 0006) should matter.
The fair comparison keeps the best integration found here (self-integration with a lock and union merges) and changes
only the workspace: plain worktrees against `ws.sh` workspaces with a warm shared build output.

## Limits

Two to three runs per mode, one repository, one model, small tasks.

# Bench 0008 — ageing base and automatic update

Date: 2026-12-09. `bench/matrix-refresh.sh` (`sim.py --refresh`), raw results in
`bench/results/0008.jsonl`.

Conditions:
- overlayfs, 8 simulated agents, 16 real tomorrow-code commits, adaptive batches;
- simulated verification of 5 s;
- 3 repetitions per mode.

An agent thinks for 5 s, writes, then thinks for another 5 s before submitting. With `--refresh`:
- **before writing**, its base moves to the current head of main if main has moved forward;
- **at submission**, it moves there too, provided that no file modified on main in the meantime is
  among the agent's files. For overlayfs, changing the `lowerdir` is enough.

| Mode | Merged tasks | Agent-side rejections | Merges/min (mean) | Duration (mean) |
|------|------------------|-------------------|----------------------|-----------------|
| without update | 14/16 every time | 8, 8, 8 | 19.2 | 44.7 s |
| with update | **16/16** every time | **4, 6, 5** | 19.5 | 49.2 s |

Updates performed: 15 before writing and 15 at submission; 8 skipped because of a file overlap.

## Reading

- **No more abandoned tasks**: all tasks succeed, versus 87.5 % without update. The two commits that
  always failed depended on changes merged while the agent was working.
- **About half as much lost work**: 5 rejections on average instead of 8. Each rejection is a task
  redone by an agent, so lost time and tokens.
- **Throughput per minute does not change.** Total duration rises a little because difficult tasks
  succeed instead of being abandoned.
- The update at submission is often skipped out of caution (8 times out of 23): it should be
  compared with a real 3-way merge of the layer.

**Conclusion:** automatic base update is worth it. It costs almost nothing on overlayfs (a change of
`lowerdir`) and removes most of the lost work. It must be part of the daemon.

## Limits

Simulated agents, which write everything at once in the middle of the task. Real agents write
continuously, which makes the update before writing less frequent and the one at submission more
important.

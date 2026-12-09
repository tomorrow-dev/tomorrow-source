# Bench 0009 — density and per-agent limits

Date: 2026-12-09. `bench/density.sh 2 4 8`, raw results in `bench/results/0009.jsonl`.

Each agent works in a `ws.sh` workspace, with a layer on a shared warm build base (bench 0006). It
loops for 90 s: modify a file of `tmrw-core`, then `cargo check -j1`.

Two modes are compared:
- **no limit**;
- **cgroup per agent**: 1 core and 1 GiB, via `systemd-run --user --scope`, without root.

The whole run is capped at 8 cores out of 16 and runs at minimum priority, so as not to disturb the
rest of the machine.

| Agents | Limits | Verifications/min | p50 | p95 | Verifications per agent (min–max) | Peak memory per agent |
|--------|---------|------------|-----|-----|----------------------------|-----------------------|
| 2 | none | 8.0  | 13.6 s | 24.6 s | 6–6   | – |
| 2 | cgroup | 16.0 | 6.8 s  | 11.8 s | 12–12 | 517 MB |
| 4 | none | 26.7 | 7.6 s  | 14.3 s | 10–10 | – |
| 4 | cgroup | 34.0 | 6.4 s  | 13.4 s | 12–13 | 505 MB |
| 8 | none | 44.0 | 9.0 s  | 16.4 s | 8–9   | – |
| 8 | cgroup | 53.3 | 9.4 s  | **10.9 s** | 10–10 | 511 MB |

## Reading

- **Throughput rises almost linearly** from 2 to 8 agents (16 → 53 verifications/min with cgroup),
  up to the 8-core cap: at 8 agents, median latency goes back up (9.4 s versus 6.4 s at 4), a sign
  of saturation.
- **Per-agent limits cost nothing and stabilise latency**: at 8 agents, p95 drops from 16.4 s to
  10.9 s, and each agent gets the same share (10 verifications each). Without limits, `cargo` and
  the other agents' processes compete for the cores.
- **Cost of an agent that compiles: about 1 core and 0.5 GB.** On this machine (16 cores, 15 GB),
  memory limits it to about 25 agents compiling at the same time, and the CPU to 16.
- Real AI agents spend most of their time waiting for the model and only compile now and then: real
  density should be several times higher. This has to be measured with real agents.

## Limits

- A single run.
- The "no limit" mode always runs first for each N: part of the gap may come from colder caches
  (the first point, N=2, is probably the most affected).
- A single Rust crate, and the machine was shared with other work during the measurement.

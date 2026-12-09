# Bench 0006 — layered build artifacts

Date: 2026-12-09. `bench/build-layers.sh 3 tmrw-core` (built on `bench/ws.sh`), raw results in
`bench/results/0006.jsonl`.

Principle: a starting build (the "seed") is done once, at the fixed workspace path
(`/tmp/tsrc-work`). Its `target/` directory becomes a **warm read-only base**. Each agent gets an
overlay layer on `target/` on top of this base, modifies a different file of `tmrw-core` and reruns
`cargo check`, in parallel with the others. Conditions: 2 cores per agent, minimum priority, without
sccache.

| Step | Duration | CPU | Disk |
|-------|-------|-----|--------|
| Seed (once) | 181 s | – | 360 MB of warm base |
| 3 agents in parallel, each with its modification | **24 s** | **26 s** in total | **20 MB** of layers in total |

Compare with bench 0004 (3 agents, one `target` directory each, cold): 146 s, 550 s of CPU and
1,080 MB.

## Reading

- With a shared warm base, **each agent only recompiles what its modification touches**, without a
  global lock (unlike the shared `target` directory of bench 0004) and without copying.
- Gain over one directory per agent: **6 times faster, 21 times less CPU, 54 times less disk**.
- The mechanism does not depend on the language: the same layer applies to `node_modules`, `vendor`,
  `obj/bin`, `build/` or `.venv`. It assumes that all agents see the code at the same path, which
  `ws.sh` guarantees.
- The warm base must be rebuilt when main moves forward. The cost is paid once for all agents; how
  often to do it remains to be studied (at each merge, or per batch).

## Limits

A single run, a single Rust crate, 3 agents. The same mechanism still has to be validated on
`node_modules` and a C/C++ build.

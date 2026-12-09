# Bench 0004 — shared build cache (Rust)

Date: 2026-12-09. `bench/build-cache.sh 3 tmrw-core`, raw results in `bench/results/0004.jsonl`.
Conditions: 3 agents compile at the same time, each in an overlayfs workspace, with 2 cores each
and minimum priority. Wave 1 cold, wave 2 with new agents on identical paths.

| Mode | Wave 1 | Wave 2 | CPU wave 1 | Disk |
|------|---------|---------|-------------|--------|
| one `target` per agent       | 146 s | 147 s | 550 s | 1,080 MB |
| `target` per agent + sccache | 218 s | 95 s  | n/m   | 1,026 MB |
| one shared `target`         | 104 s | 0.8 s | 141 s | 360 MB |

n/m: with sccache, compilation runs in the server, which `time` does not count.

## Reading

- **A shared `target` directory clearly wins**: 4 times less CPU cold, near-zero rebuild warm, 3
  times less disk. Cargo's lock serialises builds, but a single compilation is enough.
- **sccache costs more than it gives when cold** (agents miss the cache at the same time), and it
  helps when warm without avoiding a full target directory per agent.
- **Key point, valid for all languages: the absolute path of the code is part of the cache key.**
  Wave 2 is instant because the workspaces have the same paths as in wave 1. With user namespaces,
  each workspace can be mounted at **the same path for all agents** (for example `/work`), which
  makes all caches shareable.

## To test next

- Same `/work` path for all agents through the mount namespace, with a shared cache: different
  agents, same paths.
- **Layered artifacts**: a warm read-only build base (target, node_modules, vendor, obj), plus one
  overlay layer per agent. Universal, no global lock, and no copy.

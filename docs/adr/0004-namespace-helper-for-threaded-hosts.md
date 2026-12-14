---
id: 0004
title: A threaded host enters a workspace through a re-executed helper
status: accepted
---

## Context

`Workspace::run` and `Workspace::destroy` call `unshare(CLONE_NEWUSER)` in the calling process, which the kernel
refuses to a multi-threaded process. A host that runs under an async runtime (tomorrow-code, ADR 0021 there) had to
call them in a `pre_exec` closure, between fork and exec: `unsafe`, and the code allocates there, which only holds
because glibc's allocator survives a fork of a threaded process.

## Decision

`Workspace::command(layers, cmd, fuse_binary, env)` and `Workspace::destroy_command()` return a `std::process::Command`
that re-executes the current binary (`/proc/self/exe`) with `__tsrc-ws-helper` as first argument. The host calls
`tsrc_ws::run_helper()` at the top of `main`, before any thread starts; in the helper it parses the arguments, does
the namespace work in a fresh single-threaded process and exits with the command's code (125 after printing the
error if the workspace cannot be set up). Nothing runs between fork and exec, and no `unsafe` is needed.

Rejected: a separate helper binary (must be installed and found), and the `unshare`/`mount` tools of util-linux
(the overlay and layer logic would be duplicated in shell).

## Consequences

- The host must call `run_helper` first in `main`; a host that forgets gets its own CLI run with unknown arguments.
- `/proc/self/exe` keeps working if the binary is replaced on disk during an upgrade.
- The FUSE backend still needs the `tsrc-fs` binary at `fuse_binary`: its server lives in `bench/tsrc-fs`, outside
  the workspace, and is not yet a library the helper could run in-process.

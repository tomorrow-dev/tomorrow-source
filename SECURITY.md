# Security policy

Tomorrow Source creates workspaces with Linux user namespaces and overlay or FUSE mounts, runs build and verification
commands on behalf of coding agents, and writes Git objects. A flaw that lets an agent, a repository or a crafted
change escape its workspace, read another agent's workspace, or tamper with the shared object store is a security
issue.

## Supported versions

Tomorrow Source is a research preview with no release yet: only the `main` branch receives fixes.

## Reporting a vulnerability

Report it privately through GitHub:
[Security → Report a vulnerability](https://github.com/tomorrow-dev/tomorrow-source/security/advisories/new).
Do not open a public issue.

Include what an attacker can do, the steps to reproduce, and the commit. You will get an answer within a week; a fix
and an advisory follow once the issue is confirmed, crediting you unless you prefer otherwise.

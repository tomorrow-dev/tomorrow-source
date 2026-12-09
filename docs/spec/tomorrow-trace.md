# tomorrow-trace — draft v0

This format describes the provenance of a changeset produced by an agent. It depends on no VCS.

## Minimal version: Git trailers

```
Trace-Task: <task-id>             # backlog, issue, URL
Trace-Agent: tomorrow-code/0.4.1  # tool/version
Trace-Model: claude-opus-5-5
Trace-Session: <session-id>       # allows replaying the transcript
Trace-Verify: pass sha256:<hash>  # result and hash of the verification report
```

## Full version: Git notes (`refs/notes/trace`) or jj metadata, as JSON

```json
{
  "v": 0,
  "task": { "id": "", "source": "", "title": "" },
  "agent": { "name": "", "version": "", "harness": "" },
  "model": { "id": "", "provider": "", "effort": "" },
  "prompt": { "sha256": "", "uri": "" },
  "session": { "id": "", "transcript_uri": "" },
  "verify": [{ "cmd": "", "status": "pass|fail", "report_sha256": "" }],
  "parents": ["<change-id>"],
  "contributors": [{ "kind": "agent|human", "id": "", "hunks": ["path:start-end"] }],
  "human": { "reviewed_by": null, "approved": false },
  "sig": null
}
```

## Rules

- One changeset maps to one task. Several changesets can carry the same task.
- Prompts and transcripts are referenced by their hash and never included in clear text: they can
  contain secrets.
- A changeset without a passing `verify` cannot enter the merge queue.

## v0 decisions

- Optional signature (`sig` field, SSH key).
- Local transcripts, referenced by URI and hash, with optional export to a bucket.
- Mixed changeset: `contributors[]` list with per-hunk attribution, filled in by the daemon.

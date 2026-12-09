# tomorrow-trace — brouillon v0

Ce format décrit la provenance d'un changeset produit par un agent. Il ne dépend d'aucun VCS.

## Version minimale : trailers Git

```
Trace-Task: <id-tâche>            # backlog, issue, URL
Trace-Agent: tomorrow-code/0.4.1  # outil/version
Trace-Model: claude-opus-5-5
Trace-Session: <id-session>       # permet de rejouer le transcript
Trace-Verify: pass sha256:<hash>  # résultat et empreinte du rapport de vérification
```

## Version complète : notes Git (`refs/notes/trace`) ou métadonnées jj, en JSON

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

## Règles

- Un changeset correspond à une tâche. Plusieurs changesets peuvent porter la même tâche.
- Les prompts et transcripts sont référencés par leur empreinte et ne sont jamais inclus en clair : ils
  peuvent contenir des secrets.
- Un changeset sans `verify` réussi ne peut pas entrer dans la file de merge.

## Décisions v0

- Signature optionnelle (champ `sig`, clé SSH).
- Transcripts locaux, référencés par URI et empreinte, avec export possible vers un bucket.
- Changeset mixte : liste `contributors[]` avec attribution par hunk, remplie par le démon.


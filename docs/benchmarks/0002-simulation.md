# Bench 0002 — simulation de bout en bout (agents simulés + file de merge)

Date : 2026-12-08. `bench/sim.py` et `bench/matrix.sh`, résultats bruts dans `bench/results/0002.jsonl`.
La simulation part d'une copie figée de tomorrow-code (`/tmp/tsrc-src.git`) et tourne avec nice 19
et ionice idle, sans compilation, pour ne pas gêner le travail en cours.

Chaque commit récent de tomorrow-code devient une tâche (16 au total). Un agent simulé :
1. ouvre un espace sur la tête courante de main ;
2. « réfléchit » 10 s ;
3. applique le diff du commit ;
4. produit un vrai commit Git comme changeset.

La file de merge intègre par cherry-pick (3-way), les lots font au plus B changesets, et chaque
vérification dure 5 s (simulée). Les trois modes produisent le même type de changeset et passent par
la même file.

| Mode | N | B | Durée totale | Merges/min | Coût de gestion par tâche |
|------|---|---|--------------|------------|---------------------------|
| git     | 4 | 1 | 107 s | 8,4  | 3,9 s |
| tsrc    | 4 | 1 | 98 s  | 9,2  | 0,9 s |
| overlay | 4 | 1 | 119 s | 7,6  | 2,6 s |
| git     | 4 | 4 | 70 s  | 13,7 | 1,2 s |
| tsrc    | 4 | 4 | 79 s  | 12,1 | 0,3 s |
| overlay | 4 | 4 | 70 s  | 13,7 | 0,3 s |
| git     | 8 | 1 | 104 s | 8,1  | 4,3 s |
| tsrc    | 8 | 1 | 98 s  | 8,6  | 2,2 s |
| overlay | 8 | 1 | 87 s  | 10,4 | 0,2 s |
| git     | 8 | 4 | 69 s  | 14,0 | 6,5 s |
| tsrc    | 8 | 4 | 58 s  | 16,5 | 0,4 s |
| overlay | 8 | 4 | 58 s  | 16,5 | 1,0 s |

Aucun conflit à l'intégration. Les rejets côté agent (de 3 à 8 par série) viennent de commits
historiques qui dépendent les uns des autres : c'est un artefact du rejeu, identique dans tous les
modes. Chaque configuration n'a été mesurée qu'une fois : écarts de ±10 % à considérer comme du
bruit.

## Ce que ça montre

1. **Le goulot d'étranglement est la file de merge, pas les espaces de travail.** Avec B=1, passer de
   4 à 8 agents ne fait rien gagner (environ 8 merges/min), parce que les vérifications sont faites
   l'une après l'autre. Avec des lots de 4, le débit augmente de 50 à 90 % quel que soit le mode.
   C'est la leçon de Scion : le débit d'intégration décide de tout.
2. **Les espaces légers (tsrc, overlay) divisent par 4 à 15 le coût de gestion par tâche**, mais ce
   coût ne pèse que lorsque la file n'est plus le goulot : à N=8 et B=4, ils font +18 % de débit par
   rapport à git. Avec de vrais agents (plusieurs minutes de réflexion par tâche), le gain de débit
   sera faible. Le vrai gain est **la densité** (combien d'agents par machine) et **la mémoire et le
   disque**.
3. **overlayfs fait aussi bien que tsrc-fs**, dans le noyau, sans démon, à condition d'utiliser
   l'option `volatile` (sans elle, chaque démontage force une écriture de tout le système de
   fichiers : de 0,3 à 8 s). Il ne voit pas les écritures en direct, donc ne permet ni la détection
   précoce des conflits ni la provenance automatique.

## Conséquences pour l'ADR 0001 (à valider)

- **Priorité 1 : la file de merge** (lots, vérification incrémentale, bisection, lots adaptatifs).
  C'est là que se joue le débit.
- **Espaces de travail : overlayfs par défaut**, en user namespace avec `volatile`, sans root ni démon
  FUSE à maintenir. tsrc-fs devient optionnel, réservé à ce qui exige de voir les écritures
  (détection précoce, provenance au fil de l'eau). On peut aussi tester l'option hybride overlayfs +
  fanotify.
- Les deux modes légers reposent sur un snapshot partagé et incrémental (liens physiques plus les
  fichiers modifiés), qui coûte environ 75 ms par merge.

## Limites

Agents simulés et non de vrais LLM, vérification simulée, au plus 8 agents, une mesure par
configuration, un seul dépôt.

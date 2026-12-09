# Bench 0008 — base qui vieillit et mise à jour automatique

Date : 2026-12-09. `bench/matrix-refresh.sh` (`sim.py --refresh`), résultats bruts dans
`bench/results/0008.jsonl`.

Conditions :
- overlayfs, 8 agents simulés, 16 commits réels de tomorrow-code, lots adaptatifs ;
- vérification simulée de 5 s ;
- 3 répétitions par mode.

Un agent réfléchit 5 s, écrit, puis réfléchit encore 5 s avant de soumettre. Avec `--refresh` :
- **avant d'écrire**, sa base passe sur la tête courante de main si elle a avancé ;
- **à la soumission**, elle y passe aussi, à condition qu'aucun fichier modifié entre-temps sur main
  ne fasse partie de ceux de l'agent. Pour overlayfs, il suffit de changer le `lowerdir`.

| Mode | Tâches intégrées | Rejets côté agent | Merges/min (moyenne) | Durée (moyenne) |
|------|------------------|-------------------|----------------------|-----------------|
| sans mise à jour | 14/16 à chaque fois | 8, 8, 8 | 19,2 | 44,7 s |
| avec mise à jour | **16/16** à chaque fois | **4, 6, 5** | 19,5 | 49,2 s |

Mises à jour effectuées : 15 avant écriture et 15 à la soumission ; 8 évitées à cause d'un
chevauchement de fichiers.

## Lecture

- **Plus aucune tâche abandonnée** : toutes les tâches aboutissent, contre 87,5 % sans mise à jour.
  Les deux commits qui échouaient toujours dépendaient de changements intégrés pendant que l'agent
  travaillait.
- **Environ deux fois moins de travail perdu** : 5 rejets en moyenne au lieu de 8. Chaque rejet est
  une tâche refaite par un agent, donc du temps et des tokens perdus.
- **Le débit par minute ne change pas.** La durée totale augmente un peu parce que les tâches
  difficiles aboutissent au lieu d'être abandonnées.
- La mise à jour à la soumission est souvent évitée par prudence (8 fois sur 23) : il faudra la
  comparer à une vraie fusion 3-way de la couche.

**Conclusion :** la mise à jour automatique de la base vaut la peine. Elle ne coûte presque rien en
overlayfs (un changement de `lowerdir`) et supprime la plupart du travail perdu. Elle doit faire
partie du démon.

## Limites

Agents simulés, qui écrivent tout d'un coup au milieu de la tâche. Les vrais agents écrivent en
continu, ce qui rend la mise à jour avant écriture moins fréquente et celle à la soumission plus
importante.

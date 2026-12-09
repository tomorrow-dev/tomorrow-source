# Bench 0003 — file d'intégration avec vraie vérification

Date : 2026-12-09. `bench/matrix-verify.sh`, résultats bruts dans `bench/results/0003.jsonl`.

Conditions :
- 8 agents simulés dans des espaces overlayfs ;
- 16 commits réels de tomorrow-code, 10 s de « réflexion » par tâche ;
- vérification : un vrai `cargo check -p <crates touchées>` sur 2 cœurs, à priorité minimale, sans
  sccache, dossier target partagé et préchauffé.

| Lots | Durée totale | Intégrés | Merges/min | Échecs de vérif | Bisections | Durée moy. d'une vérif |
|------|--------------|----------|------------|-----------------|------------|------------------------|
| fixes, 1   | 319 s | 14/16 | 2,63 | 2 | 0 | 19,0 s |
| fixes, 4   | 221 s | 14/16 | 3,80 | 2 | 2 | 22,3 s |
| adaptatifs | 143 s | 14/16 | **5,87** | 1 | 0 | 24,2 s |

Les 2 tâches abandonnées dans chaque configuration sont des commits historiques qui ne compilent
pas hors de leur ordre d'origine. La vérification les attrape réellement (`could not compile tmrw`) :
c'est le comportement attendu.

## Lecture

- **Lots adaptatifs : 2,2 fois le débit de la vérification un par un**, et 1,5 fois celui des lots
  fixes de 4. Le lot grandit quand la file s'allonge et se réduit après un échec, ce qui évite de
  payer des bisections sur de gros lots.
- **Une vérification coûte un peu plus cher sur un lot** (24 s au lieu de 19 s), mais ce coût est
  amorti sur environ 3 changesets.
- **La bisection fonctionne** : les changesets fautifs sont isolés et les autres intégrés.
- Une seule mesure par configuration : à répéter avant de figer des chiffres. L'ordre de grandeur
  (environ ×2) est nettement au-dessus du bruit observé (±10 %).

Cela confirme le choix de l'ADR 0002 : lots adaptatifs avec bisection.

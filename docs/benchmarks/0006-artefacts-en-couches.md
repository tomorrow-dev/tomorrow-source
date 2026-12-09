# Bench 0006 — artefacts de build en couches

Date : 2026-12-09. `bench/build-layers.sh 3 tmrw-core` (s'appuie sur `bench/ws.sh`), résultats bruts
dans `bench/results/0006.jsonl`.

Principe : une compilation de départ (« graine ») est faite une fois, au chemin fixe des espaces
(`/tmp/tsrc-work`). Son dossier `target/` devient une **base chaude en lecture seule**. Chaque agent
reçoit une couche overlay sur `target/` par-dessus cette base, modifie un fichier différent de
`tmrw-core` et relance `cargo check`, en parallèle avec les autres. Conditions : 2 cœurs par agent,
priorité minimale, sans sccache.

| Étape | Durée | CPU | Disque |
|-------|-------|-----|--------|
| Graine (une seule fois) | 181 s | – | 360 Mo de base chaude |
| 3 agents en parallèle, chacun avec sa modification | **24 s** | **26 s** au total | **20 Mo** de couches au total |

À comparer au bench 0004 (3 agents, un dossier `target` chacun, à froid) : 146 s, 550 s de CPU et
1 080 Mo.

## Lecture

- Avec une base chaude partagée, **chaque agent ne recompile que ce que sa modification touche**, sans
  verrou global (contrairement au dossier `target` partagé du bench 0004) et sans copie.
- Gain par rapport à un dossier par agent : **6 fois plus rapide, 21 fois moins de CPU, 54 fois
  moins de disque**.
- Le mécanisme ne dépend pas du langage : la même couche s'applique à `node_modules`, `vendor`,
  `obj/bin`, `build/` ou `.venv`. Il suppose que tous les agents voient le code au même chemin, ce
  que `ws.sh` garantit.
- La base chaude doit être reconstruite quand main avance. Le coût est payé une fois pour tous les
  agents ; sa fréquence reste à étudier (à chaque merge, ou par lot).

## Limites

Une seule exécution, un seul crate Rust, 3 agents. Il faut encore valider le même mécanisme sur
`node_modules` et un build C/C++.

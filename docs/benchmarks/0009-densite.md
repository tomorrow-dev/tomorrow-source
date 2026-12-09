# Bench 0009 — densité et limites par agent

Date : 2026-12-09. `bench/density.sh 2 4 8`, résultats bruts dans `bench/results/0009.jsonl`.

Chaque agent travaille dans un espace `ws.sh`, avec une couche sur une base de build chaude partagée
(bench 0006). Il boucle pendant 90 s : modifier un fichier de `tmrw-core`, puis `cargo check -j1`.

Deux modes sont comparés :
- **sans limite** ;
- **cgroup par agent** : 1 cœur et 1 Gio, via `systemd-run --user --scope`, sans root.

L'ensemble est plafonné à 8 cœurs sur 16 et tourne à priorité minimale, pour ne pas gêner le reste de
la machine.

| Agents | Limites | Vérifs/min | p50 | p95 | Vérifs par agent (min–max) | Pic mémoire par agent |
|--------|---------|------------|-----|-----|----------------------------|-----------------------|
| 2 | aucune | 8,0  | 13,6 s | 24,6 s | 6–6   | – |
| 2 | cgroup | 16,0 | 6,8 s  | 11,8 s | 12–12 | 517 Mo |
| 4 | aucune | 26,7 | 7,6 s  | 14,3 s | 10–10 | – |
| 4 | cgroup | 34,0 | 6,4 s  | 13,4 s | 12–13 | 505 Mo |
| 8 | aucune | 44,0 | 9,0 s  | 16,4 s | 8–9   | – |
| 8 | cgroup | 53,3 | 9,4 s  | **10,9 s** | 10–10 | 511 Mo |

## Lecture

- **Le débit monte presque linéairement** de 2 à 8 agents (16 → 53 vérifs/min avec cgroup), jusqu'au
  plafond de 8 cœurs : à 8 agents, la latence médiane remonte (9,4 s contre 6,4 s à 4), signe de
  saturation.
- **Les limites par agent ne coûtent rien et stabilisent la latence** : à 8 agents, le p95 passe de
  16,4 s à 10,9 s, et chaque agent obtient la même part (10 vérifs chacun). Sans limite, `cargo` et
  les processus des autres agents se disputent les cœurs.
- **Coût d'un agent qui compile : environ 1 cœur et 0,5 Go.** Sur cette machine (16 cœurs, 15 Go),
  la mémoire limite à environ 25 agents qui compilent en même temps, et le processeur à 16.
- De vrais agents IA passent l'essentiel de leur temps à attendre le modèle et ne compilent que par
  moments : la densité réelle devrait être plusieurs fois plus élevée. C'est à mesurer avec de vrais
  agents.

## Limites

- Une seule exécution.
- Le mode « sans limite » passe toujours en premier pour chaque N : une partie de l'écart peut venir
  de caches plus froids (le premier point, N=2, en est probablement le plus affecté).
- Un seul crate Rust, et la machine était partagée avec d'autres travaux pendant la mesure.

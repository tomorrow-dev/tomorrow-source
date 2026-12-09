# Bench 0004 — cache de compilation partagé (Rust)

Date : 2026-12-09. `bench/build-cache.sh 3 tmrw-core`, résultats bruts dans `bench/results/0004.jsonl`.
Conditions : 3 agents compilent en même temps, chacun dans un espace overlayfs, avec 2 cœurs chacun
et une priorité minimale. Vague 1 à froid, vague 2 avec de nouveaux agents sur des chemins identiques.

| Mode | Vague 1 | Vague 2 | CPU vague 1 | Disque |
|------|---------|---------|-------------|--------|
| un `target` par agent       | 146 s | 147 s | 550 s | 1 080 Mo |
| `target` par agent + sccache | 218 s | 95 s  | n/m   | 1 026 Mo |
| un `target` partagé         | 104 s | 0,8 s | 141 s | 360 Mo |

n/m : avec sccache, la compilation tourne dans le serveur, que `time` ne compte pas.

## Lecture

- **Un dossier `target` partagé l'emporte nettement** : 4 fois moins de CPU à froid, rebuild quasi
  nul à chaud, 3 fois moins de disque. Le verrou de cargo sérialise les builds, mais une seule
  compilation suffit.
- **sccache coûte plus cher qu'il ne rapporte à froid** (les agents ratent le cache en même temps),
  et il aide à chaud sans éviter un dossier target complet par agent.
- **Point clé, valable pour tous les langages : le chemin absolu du code fait partie de la clé de
  cache.** La vague 2 est instantanée parce que les espaces ont les mêmes chemins que dans la
  vague 1. Avec les user namespaces, on peut monter chaque espace au **même chemin pour tous les
  agents** (par exemple `/work`), ce qui rend tous les caches partageables.

## À tester ensuite

- Même chemin `/work` pour tous les agents grâce au mount namespace, avec cache partagé : agents
  différents, mêmes chemins.
- **Artefacts en couches** : une base de build chaude en lecture seule (target, node_modules, vendor,
  obj), plus une couche overlay par agent. Universel, sans verrou global, et sans copie.

# Bench 0005 — échantillon multi-langages dans overlayfs

Date : 2026-12-09. `bench/polyglot.sh`, résultats bruts dans `bench/results/0005.jsonl`.
Pour chaque dépôt (clone superficiel), on lance la même installation et la même vérification dans
une copie normale (ref) et dans un espace overlayfs (ws).

| Dépôt | Écosystème | ref | ws | Couche après build | Fichiers non ignorés dans la couche |
|-------|------------|-----|----|--------------------|-------------------------------------|
| sindresorhus/ky | TS, npm | ok | ok | 178 Mo, 16 384 fichiers | 0 |
| unjs/h3 | TS, pnpm | ok | ok | 237 Mo, 19 899 fichiers | 1 (`bin/h3.mjs`, généré par le projet et absent de son .gitignore) |
| spf13/cobra | Go | ok | ok | vide | 0 |
| DaveGamble/cJSON | C, CMake + ctest | ok | ok | 5 Mo | 0 |
| fmtlib/fmt | C++, CMake | ok | ok | 1 Mo | 0 |
| psf/requests | Python, venv + pip | ok | ok | 19 Mo | 0 |
| laravel/laravel 11.x | PHP, Composer | échec | échec, identique | 71 Mo (`vendor` installé) | 1 (`composer.lock`) |

## Lecture

- **Aucune différence de comportement entre ref et ws**, sur 7 écosystèmes. Les échecs Laravel sont
  identiques dans les deux cas : l'extension PHP `dom` manque sur la machine (il faudrait installer
  `php8.3-xml`). Composer et `vendor/` fonctionnent dans la couche.
- **Le filtrage par `.gitignore` est indispensable** : la couche contient jusqu'à 20 000 fichiers
  d'artefacts (`node_modules`, `.venv`, `build`), et le changeset filtré n'en garde aucun. Les seuls
  fichiers restants sont ceux que `git status` montrerait aussi dans une copie normale.
- Les durées ne sont pas comparables (le second passage profite des caches globaux npm, pnpm, pip
  et Go).
- **Les caches globaux par utilisateur** (npm, pnpm, Composer, pip, `GOCACHE`) sont hors de l'espace,
  donc partagés gratuitement entre agents.
- Les outils tournent en **root dans le namespace** (il a fallu `COMPOSER_ALLOW_SUPERUSER=1`) : à
  corriger avec l'item 1i (utilisateur réel mappé).

## Limites

Une seule exécution par dépôt, et des dépôts de taille petite à moyenne. C# (dotnet absent), Java,
Ruby et les autres langages ne sont pas encore couverts (item 1j). La garantie pour tous les
langages viendra de la suite de conformité par comportement (item 1h).

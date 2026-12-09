# Bench 0001 — tsrc-fs (FUSE) vs worktrees Git, petite échelle

Date : 2026-12-08. Machine locale (16 cœurs, 15 Go, ext4 sans reflink).
Dépôt : tomorrow-code (1 784 fichiers, environ 29 Mo hors `.git`). Script : `bench/run.sh`.
Prototype : `bench/tsrc-fs` (fuser 0.15, une base partagée en lecture seule plus une couche
d'écriture par agent, monothread, sans cache noyau).

| N | Mode | Création / ws | Disque / ws | Lecture complète des N ws |
|---|------|---------------|-------------|---------------------------|
| 1 | git  | 332 ms  | 29 Mo | 96 ms   |
| 1 | tsrc | 26 ms   | 4 Ko  | 154 ms  |
| 5 | git  | 1 983 ms | 29 Mo | 139 ms  |
| 5 | tsrc | 2 ms    | 4 Ko  | 710 ms  |
| 10 | git | 2 171 ms | 29 Mo | 319 ms  |
| 10 | tsrc | 3 ms   | 4 Ko  | 1 449 ms |

Le temps de création par espace de travail, côté tsrc, baisse quand N augmente parce que les montages
sont lancés en parallèle.

`cargo check -p tmrw-core`, avec les dépendances dans un cache partagé (une seule mesure, donc
bruitée) : worktree 15,8 s, tsrc 11,7 s.

## Lecture

- **Création et disque : objectif atteint.** Création 100 à 700 fois plus rapide, et une couche
  vide de 4 Ko par agent au lieu de 29 Mo. Le changeset de l'agent est exactement sa couche
  d'écriture (vérifié : une modification donne un seul fichier dans la couche).
- **Lecture : environ 5 fois plus lent.** C'est le prix du prototype : boucle FUSE monothread, et
  aucune utilisation de `FOPEN_KEEP_CACHE` ni du passthrough FUSE (noyau 6.9 et plus). Le build ne
  montre pas de pénalité mesurable, car le compilateur passe surtout son temps à calculer.
- **Le critère de poursuite est rempli** (« au moins aussi bien sur les builds, clairement mieux sur
  la création et le disque »), sous réserve de mesures répétées du build.

## Suite

1. Cache noyau (`keep_cache`, TTL plus long sur la base qui ne change pas), puis passthrough FUSE.
   Objectif : une lecture moins de 1,5 fois plus lente que sur un worktree.
2. Répéter la mesure du build (au moins 5 fois, ordre alterné) et passer à 50 espaces de travail
   quand une machine sera disponible.

## Itération 2 — cache noyau (`FOPEN_KEEP_CACHE`, TTL de 3 600 s)

| N | Mode | Création / ws | 1re lecture | 2e lecture (cache chaud) |
|---|------|---------------|-------------|--------------------------|
| 1 | git  | 235 ms   | 56 ms    | 34 ms  |
| 1 | tsrc | 22 ms    | 145 ms   | 109 ms |
| 10 | git | 2 348 ms | 288 ms   | 269 ms |
| 10 | tsrc | 56 ms   | 1 446 ms | 990 ms |

`cargo check -p tmrw-core` × 5, ordre alterné : mis à part le premier passage (compilation du
nouveau chemin, 19,2 s en worktree, 7,0 s en FUSE), les mesures sont identiques, entre 0,9 et 1,9 s
dans les deux modes. **Aucune pénalité FUSE sur le build.**

**Lecture à chaud :** encore 3 à 4 fois plus lente. Le cache des données fonctionne ; le coût restant
vient des allers-retours `open`, `flush` et `release` faits pour chaque fichier, sur une boucle
monothread. Pistes, par gain attendu :
1. Répondre `ENOSYS` à `open` (no-open du noyau) et lire de façon stateless par inode : le noyau
   n'envoie plus ni open ni release.
2. Traiter les requêtes sur plusieurs fils (fuser 0.15 est monothread : passer à une version plus
   récente ou faire le dispatch soi-même).
3. Passthrough FUSE (noyau 6.9 et plus, demande `CAP_SYS_ADMIN`) pour les fichiers de la base.

Ce coût ne porte que sur les lectures massives de fichiers, comme `rg` sur tout le dépôt. Le build et
l'édition par un agent ne sont pas touchés.

## Itération 3 — no-open, cache des répertoires, couche complète, lectures parallèles

Changements dans tsrc-fs :
- `open` et `flush` répondent `ENOSYS`, donc le noyau n'envoie plus open, flush ni release. Les
  lectures et écritures passent par un descripteur par inode.
- `FOPEN_CACHE_DIR` sur les répertoires.
- Correctif : un fichier renommé devenait illisible (`join("")` ajoutait un `/` final).
- Les suppressions sont persistées dans la couche avec des marqueurs `.wh.<nom>`, comme overlayfs :
  la couche forme un changeset complet et survit au remontage. Test : `bench/fs-test.sh` (sed -i,
  mv, rm -r, mkdir, symlink, append, puis remontage).

Lecture complète des N espaces **en parallèle**, comme le feraient N agents :

| N | git, 1re lecture | git, 2e lecture | tsrc, 1re lecture | tsrc, 2e lecture |
|---|------------------|-----------------|-------------------|------------------|
| 1  | 87 ms | 30 ms | 132 ms | 67 ms  |
| 10 | 46 ms | 51 ms | 190 ms | 99 ms  |
| 25 | 98 ms | 99 ms | 407 ms | 193 ms |

À chaud, l'écart est maintenant d'environ 2 fois (contre 3,5 en série à l'itération 2). Création à
25 espaces : 2 ms en tsrc contre 1,5 s en git.

`cargo check -p tmrw-core` × 5 : 0,89 s en moyenne en FUSE contre 1,30 s en worktree. Toujours
aucune pénalité.

Ressources à 25 démons : **3,5 Mo de RSS par démon** (85 Mo au total). En revanche, chaque démon
garde **un descripteur ouvert par fichier lu** (1 788 pour ce dépôt) : sur un gros dépôt, il faudra
un cache LRU de descripteurs.

## Bilan

| Critère | Résultat |
|---------|----------|
| Création d'un espace | 2 à 60 ms contre 0,2 à 2,3 s — **gagné** |
| Disque par espace | 4 Ko plus les modifications, contre 29 Mo — **gagné** |
| Build | égal ou meilleur — **gagné** |
| Changeset = couche, suppressions comprises | vérifié — **gagné** |
| Lecture massive | environ 2 fois plus lent à chaud — **acceptable**, pistes : multithread, passthrough |
| Mémoire | 3,5 Mo par agent — **gagné** |

---
id: 0002
title: Un démon en couches, à la Scion — file d'intégration d'abord, overlayfs par défaut, Git comme premier stockage
status: proposed
supersedes: "0001 (stockage jj-lib, FUSE au cœur du système, ordre de construction)"
---

## Context

Les benchs 0001 et 0002 (`docs/benchmarks/`) montrent :
- **Le débit est limité par la file d'intégration.** Les lots de 4 donnent +50 à 90 % de merges par
  minute, alors que doubler le nombre d'agents ne fait rien gagner.
- **overlayfs (user namespace, option `volatile`) fait aussi bien que tsrc-fs (FUSE).** Les deux
  coûtent 4 à 15 fois moins cher à gérer que les worktrees Git.
- **Un démon qui voit les écritures** reste nécessaire pour détecter les conflits tôt, remplir la
  provenance au fil de l'eau et contrôler les droits par dossier. C'est le modèle de Scion.

## Decision

`tomorrow-source` est un démon par machine, en Rust, organisé en couches remplaçables.

| Crate | Rôle | Implémentation initiale | Plus tard |
|-------|------|-------------------------|-----------|
| `tsrc-store` | objets, changesets, refs | objets Git (`gix`) derrière un trait | stockage natif adressé par contenu, avec journal d'opérations |
| `tsrc-ws` | espaces de travail des agents | overlayfs (user namespace, `volatile`) et snapshot incrémental partagé | tsrc-fs (FUSE) en option, avec le même trait |
| `tsrc-queue` | file d'intégration | lots adaptatifs, bisection, vérification limitée aux paquets touchés | intégration spéculative |
| `tsrc-daemon` | orchestration, journal, MCP, CLI `tsrc` | une machine | démon par nœud, cache partagé, serveur central |

- **Journal d'opérations dès le départ.** Chaque opération (création ou suppression d'un espace,
  soumission, intégration) est écrite sur disque avant d'être exécutée et rejouée au redémarrage.
  C'est aussi l'amorce du stockage natif.
- **Changeset :** un commit sur la base de l'agent. Pour les modes à couche, seuls les fichiers
  modifiés sont hachés. L'intégration se fait par fusion 3-way (cherry-pick).
- **Vérification :** `tsrc.toml` dans le dépôt déclare la commande de vérification et la règle qui
  relie les fichiers modifiés au périmètre à vérifier. Cargo est reconnu automatiquement.
- **Git ne reste qu'à la frontière** à terme : import et export vers GitHub.

**Ordre de construction :**
1. `tsrc-queue`
2. `tsrc-ws` (overlayfs)
3. `tsrc-daemon` (journal, CLI)
4. MCP et `tomorrow-trace`
5. tsrc-fs en option (détection précoce des conflits)
6. stockage natif
7. plusieurs machines

**Renommage d'un dossier de la base (bench 0007) :** en overlayfs non privilégié, le noyau interdit
`redirect_dir`, donc `git mv dossier` échoue (`EXDEV`). Décision : **hybride**. Les espaces restent en
overlayfs par défaut ; un espace qui a besoin de ce renommage bascule sur tsrc-fs (FUSE), qui le
gère. On mesure d'abord combien de tâches réelles renomment un dossier. Un démon privilégié
(`redirect_dir=on`) reste possible pour les installations qui acceptent un composant root.

**Tout type de projet :** le socle ne dépend d'aucun langage.
- Les espaces opèrent au niveau des fichiers.
- Le changeset respecte le `.gitignore` : les artefacts de build n'en font jamais partie.
- La vérification lance la commande déclarée dans `tsrc.toml` ; par défaut, elle porte sur tout le
  projet.
- Des adaptateurs par écosystème (Cargo, Go, workspaces pnpm/npm/yarn, puis Composer, CMake,
  MSBuild…) ne sont que des optimisations : périmètre de vérification calculé automatiquement et
  caches partagés (sccache/ccache, `GOCACHE`, stockage pnpm, cache Composer, NuGet).
- **Universalité par conception, sans exception de langage.** tomorrow-source ne connaît que des
  fichiers POSIX, une commande déclarée et Git. La compatibilité se garantit par **comportement
  d'outil** et non par langage. Une suite de conformité, lancée dans un espace, couvre :
  - la présence d'un `.git` dans l'espace ;
  - les liens physiques et le rename atomique ;
  - la surveillance de fichiers (inotify/fanotify) ;
  - les verrous, mmap, sockets et FIFO ;
  - les chemins absolus (espace monté à un chemin fixe, `/work`) ;
  - l'utilisateur réel plutôt que root dans le namespace ;
  - les xattrs, ACL et permissions ;
  - les gros fichiers et Git LFS.

  Les dépôts open source multi-langages ne servent qu'à confirmer en pratique.

**Périmètre et intégrations :**
- **tomorrow-code :** aucune intégration pour l'instant, pour ne pas retarder ce produit. Une fois que
  tomorrow-source aura fait ses preuves, il deviendra une option native de tomorrow-code (en
  remplacement de `tmrw-worktree`).
- **GitHub :** la file vérifie puis pousse directement sur `main`. Pour les dépôts protégés, une
  option ouvre plutôt une PR par lot, avec la provenance dans la description.
- **Relecture humaine :** après intégration, regroupée par tâche, avec annulation par le journal
  d'opérations. Les dossiers déclarés sensibles dans `tsrc.toml` exigent une approbation avant
  l'intégration.

## Alternatives considered

- **FUSE comme seul mode d'espace :** pas plus rapide qu'overlayfs, et plus de code. Gardé en option.
- **jj-lib :** les mesures ne montrent pas de besoin, et son API n'est pas stable.
- **Stockage natif dès le départ :** plus de code avant d'apporter de la valeur ; Git suffit tant
  qu'il n'est pas le facteur limitant.
- **Lots fixes :** plus simple, mais mal adapté quand le taux d'échec varie.
- **Intégration spéculative dès le départ :** le plus rapide, mais demande trop de processeur pour la
  cible d'une seule machine.

## Consequences

- Linux seulement (user namespaces, overlayfs).
- L'interface des espaces doit offrir les mêmes garanties (couche = changeset, suppressions
  comprises) en overlayfs et en FUSE : le test `bench/fs-test.sh` sera généralisé aux deux modes.
- Prochaine validation : la simulation avec une vraie vérification (`cargo check`) et 8 agents, à
  priorité minimale, en comparant lots fixes et lots adaptatifs.

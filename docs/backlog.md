# Backlog

Référence : ADR 0002. Fait : benchs 0001 (FUSE contre worktrees) et 0002 (simulation de bout en bout).

1. ~~**Simulation avec vraie vérification**~~ fait (`docs/benchmarks/0003-vraie-verification.md`, lots adaptatifs ×2,2).   : `sim.py --verify check`, 8 agents, priorité minimale ;
   comparer les lots fixes (1, 4) et les lots adaptatifs (à ajouter à sim.py).
1c. ~~**Cache de compilation partagé**~~ fait (`docs/benchmarks/0004-cache-build.md`). Suite : même chemin `/work` pour tous les agents, et artefacts en couches.
    Initial : : sccache contre un dossier `target` copy-on-write par agent,
    8 agents qui compilent réellement (processeur, disque, temps).
1d. ~~**Base périmée**~~ fait (`docs/benchmarks/0008-base-perimee.md`) : la mise à jour automatique
    supprime les abandons (16/16) et divise le travail perdu par deux ; à intégrer au démon.
    Initial : **Base périmée** : gain d'une mise à jour automatique de la base d'un agent quand les fichiers
    modifiés ne le concernent pas.
1e. ~~**Densité et cgroups**~~ fait (`docs/benchmarks/0009-densite.md`) : ~1 cœur et 0,5 Go par agent qui
    compile ; les limites par cgroup stabilisent la latence (p95 −33 % à 8 agents).
    Initial : **Densité et cgroups** : nombre d'agents réels qui tiennent sur la machine, limites de processeur
    et de mémoire par agent.
1f. ~~**Compatibilité multi-langages**~~ fait (`docs/benchmarks/0005-multi-langages.md`, 7 écosystèmes, aucune différence).   (`bench/polyglot.sh`) : installation et build/tests dans un espace
    overlayfs contre un clone normal, sur des dépôts open source (pnpm+turbo, npm, Laravel, Go,
    C/CMake, C++, Python). Vérifier aussi que le changeset reste vide après un build (artefacts
    ignorés). C# : installer dotnet ; C : installer ccache.
1g. ~~Changeset qui respecte le `.gitignore`~~ fait dans `sim.py` (`drop_ignored`).
1h. ~~**Suite de conformité par comportement**~~ faite (`docs/benchmarks/0007-conformite.md`) : 23/24 ;
    le renommage d'un dossier de la base échoue (`git mv`). Décision : hybride (ADR 0002) ;
    bascule faite (`ws.sh switch`, `git mv` d'un dossier vérifié) ; reste : la déclencher automatiquement
    et mesurer la fréquence de ces renommages sur de vraies tâches.
    Initial : **Suite de conformité par comportement** (universelle, tous langages) : sous-ensemble de
    pjdfstest et xfstests, plus des tests ciblés (liens physiques, rename, inotify, verrous, mmap,
    sockets, FIFO, xattrs, ACL, bit exécutable, gros fichiers) dans un espace overlayfs.
1i. ~~**`.git` dans chaque espace**~~ fait (`bench/ws.sh`) ; artefacts en couches validés en Rust
    (`docs/benchmarks/0006-artefacts-en-couches.md`). Reste : node_modules, C/C++, fréquence de la base chaude.
    Initial : **`.git` dans chaque espace**, pointant vers le stockage d'objets partagé, sans checkout ;
    utilisateur réel mappé (pas root) ; espace monté sur `/work`.
1j. Étendre l'échantillon multi-langages : Java/Kotlin (Gradle), C#, Ruby, Elixir, Haskell, OCaml,
    Zig, Swift, Dart.

Règle pour tous les tests avec de vrais agents : passer par un abonnement via la CLI de l'agent,
jamais par une clé API.

1k. **Traduire en anglais** les ADR, la spec et les notes de bench avant de rendre le dépôt public
    (le README l'est déjà).

2. Squelette du workspace Cargo : `tsrc-store`, `tsrc-ws`, `tsrc-queue`, `tsrc-daemon`.
3. `tsrc-queue` : lots adaptatifs, bisection, `tsrc.toml` (commande et périmètre, Cargo reconnu
   automatiquement).
4. `tsrc-ws` overlayfs : user namespace, `volatile`, snapshot incrémental partagé ; `fs-test.sh`
   généralisé aux deux modes.
5. `tsrc-daemon` : journal d'opérations, reprise après crash, CLI `tsrc`.
6. Serveur MCP et crate `tomorrow-trace`.
7. tsrc-fs en option : cache LRU des descripteurs, multithread, détection précoce des conflits.
8. Stockage natif, puis plusieurs machines.

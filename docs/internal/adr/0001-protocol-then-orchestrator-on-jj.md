---
id: 0001
title: tomorrow-source — sortir Git du chemin critique des agents (démon + FUSE + jj-lib, protocole tomorrow-trace)
status: superseded-in-part by 0002
---

## Context

Objectif : rendre le plus productifs possible des agents de code qui travaillent en même temps, en
retirant la lourdeur de Git. Git a été conçu pour des humains qui font peu de commits sur des copies
locales complètes. Avec N agents, chaque agent doit faire son propre checkout, son build, son
rebase et gérer ses conflits, et le coût augmente à peu près en N fois la taille du dépôt.

Scion (Anthropic, oct. 2026) traite ce problème côté serveur pour un monorepo géant, mais n'est pas
publié. Jujutsu (jj-lib, Rust, Apache-2.0) apporte un modèle adapté : change IDs stables, conflits
enregistrés dans les changements, journal d'opérations et stockage remplaçable. Aucun outil open
source ne couvre l'orchestration multi-agents ni la provenance.

**Métrique principale :** nombre de changesets vérifiés et intégrés par heure et par dépôt.
**Métriques secondaires :**
- temps de création d'un espace de travail ;
- part du travail des agents perdue en conflits ou en rejets ;
- coût en CPU et en disque par agent.

## Decision

`tomorrow-source` est un démon et une CLI en Rust, publiés sous Apache-2.0. Le dépôt reste privé
jusqu'au jalon 1.

1. **Les agents ne voient pas Git.** Le démon fournit à chaque agent un système de fichiers FUSE :
   - les fichiers sont chargés à la lecture, à partir d'un snapshot partagé ;
   - chaque agent a sa propre couche d'écriture ;
   - un espace de travail se crée en quelques millisecondes.

   Les écritures construisent le changeset au fil de l'eau. Il n'y a ni `add`, ni `commit`, ni
   `checkout` côté agent.
2. **Le modèle VCS vient de jj-lib, isolé derrière un trait**, avec une version fixée.
   - Au jalon 1, le stockage reste Git.
   - Ensuite, un stockage natif (contenu adressé par empreinte, journal où l'on ne fait qu'ajouter)
     remplacera Git.
   - Git ne reste qu'à la frontière : synchronisation avec GitHub au moment de publier.
3. **Détection précoce des conflits.** Le démon voit en direct les écritures qui se chevauchent entre
   agents (même fichier, même symbole). Il prévient les agents concernés ou met l'un d'eux en
   attente avant que le travail ne diverge.
4. **File de merge dans le démon.**
   - Rebase en mémoire.
   - La commande de vérification du projet est relancée sur le résultat après rebase, par lots, avec
     bisection en cas d'échec.
   - Un conflit enregistré est renvoyé à l'agent d'origine avec le contexte ; un humain n'intervient
     qu'après N échecs.
5. **Builds :** un cache partagé, adressé par contenu (sccache et cache d'actions). Un agent ne
   recompile que ce que son diff touche.
6. **Provenance (protocole `tomorrow-trace`, `docs/spec/tomorrow-trace.md`) :**
   - chaque changeset porte sa tâche, son agent, son modèle, son prompt et ses vérifications, avec
     une contribution par hunk pour les changesets mixtes humain et agent ;
   - signature optionnelle en v0 (clé SSH) ;
   - les transcripts restent en local et ne sont référencés que par leur empreinte ;
   - le démon remplit ces données lui-même, puisque toutes les écritures passent par lui.
7. **Revue** regroupée par tâche, à partir des traces.
8. **Interface :** un serveur MCP, indépendant de l'agent utilisé, et une CLI `tsrc` pour les humains
   et les scripts. Les alertes de conflit sont poussées par MCP. Une intégration native dans
   tomorrow-code viendra plus tard.
9. **Périmètre :** le démon accepte des tâches mais ne les distribue pas. Il expose les zones
   « chaudes » (où plusieurs agents écrivent) pour qu'un ordonnanceur externe les évite.
10. **Chevauchements :** détection au niveau du fichier au jalon 1, puis au niveau du symbole
    (tree-sitter).

**Jalon 1 (Linux, une machine de dev) :**
- 50 agents tomorrow-code sur le dépôt tomorrow-code ;
- un espace de travail créé en moins d'une seconde ;
- merges automatiques vérifiés ;
- provenance consultable ;
- la métrique principale mesurée et comparée à 50 worktrees Git.

**Cible :** plus de 1000 agents répartis sur plusieurs machines, grâce à un démon par nœud, un cache
régional et un serveur qui fait foi, sur le modèle de Scion. L'architecture doit le permettre sans
réécriture.

## Alternatives considered

- **Worktrees Git avec un script autour :** l'historique est partagé, mais il reste N checkouts, N
  builds, et des conflits découverts trop tard. C'est la référence à battre.
- **overlayfs plutôt que FUSE :** plus simple, mais sans visibilité fine sur les écritures, donc ni
  détection précoce ni provenance automatique.
- **API fichiers sans système de fichiers :** très léger, mais le shell et les builds ne voient pas le
  code.
- **Nouveau VCS complet sur gix :** des mois pour refaire le modèle de jj. Le stockage natif derrière
  jj-lib apporte le même gain sans ce coût.
- **Extension de jj uniquement :** ne résout pas la lourdeur des checkouts et des builds.
- **Distribué dès le départ :** prématuré avant d'avoir mesuré sur une seule machine.

## Consequences

- Le démon devient un point de défaillance unique pour les agents : le journal d'opérations doit
  permettre une reprise après crash.
- FUSE impose Linux au jalon 1 ; macOS (FSKit ou macFUSE) est repoussé.
- L'API de jj-lib n'est pas stable : le trait et la version fixée absorbent les changements.
- Les performances de FUSE avec des builds intensifs sont à mesurer dès le début (prototype de
  benchmark avant tout le reste).

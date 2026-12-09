# Bench 0007 — suite de conformité par comportement

Date : 2026-12-09. `bench/conformance.sh` (tests dans `bench/conformance.py`). Les mêmes 24 tests sont
lancés sur les mêmes fixtures dans un clone normal et dans un espace `ws.sh` (overlayfs en user
namespace, utilisateur réel, `.git`, chemin fixe). Toute différence est un défaut.

**Résultat : 23/24 comportements identiques.**

Identiques : écriture et remplacement atomique d'un fichier de la base, liens physiques (base et
nouveaux fichiers), stabilité des inodes, liens symboliques relatifs et absolus, bit exécutable,
mtime, verrous `flock` et `fcntl`, `mmap` en écriture, SQLite en WAL, socket Unix, FIFO, xattr
`user.*`, `O_TMPFILE`, noms Unicode longs, ajout à un gros fichier (50 Mo) de la base, événements
inotify, `git checkout -b`, `git commit`, `git status`.

**Différent : renommer un dossier qui vient de la base** échoue avec `EXDEV` (« Invalid cross-device
link »).
- `mv` s'en sort (il recopie le dossier quand le renommage échoue).
- **`git mv dossier`, et tout outil qui appelle `rename()` sans prévoir de repli, échouent.** Pour un
  agent qui réorganise du code, c'est un vrai défaut.
- Cause : en mode non privilégié (`userxattr`), le noyau interdit `redirect_dir`, la fonction
  d'overlayfs qui permet ce renommage. Ce n'est pas un réglage manquant : toutes les variantes
  (`redirect_dir=on`, `follow`) sont refusées au montage.

## Options

1. **Démon privilégié** (service système avec `CAP_SYS_ADMIN`, comme Docker en mode root) qui monte
   overlayfs avec `redirect_dir=on`. Corrige complètement le problème, au prix d'un composant
   privilégié.
2. **Mode FUSE (tsrc-fs)** pour tous les espaces : il gère déjà ce renommage (recopie interne), sans
   privilège, mais les lectures massives sont environ 2 fois plus lentes (bench 0001).
3. **fuse-overlayfs** (utilisé par podman sans root) : à évaluer.
**Retenu (ADR 0002) et prototypé :** `bench/ws.sh switch` convertit la couche overlayfs au format
tsrc-fs (whiteouts et dossiers opaques vers des marqueurs `.wh.`) et remonte le même espace en
FUSE, au même chemin. Vérifié : modifications et suppressions conservées, puis `git mv` d'un dossier
de la base réussi, et `git status` montre les renommages.

4. **Hybride :** overlayfs par défaut, et bascule de l'espace vers FUSE ou vers le démon privilégié à
   la première tentative de renommer un dossier de la base.

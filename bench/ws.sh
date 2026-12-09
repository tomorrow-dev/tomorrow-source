#!/usr/bin/env bash
# Prototype d'espace de travail universel (item 1i) :
#   - overlayfs sur un snapshot partagé, monté au MÊME chemin pour tous les agents ($WORK) ;
#   - l'agent tourne avec l'utilisateur réel (pas root) ;
#   - un vrai `.git` dans l'espace, qui pointe vers le stockage d'objets partagé, sans checkout.
#
# Usage :
#   ws.sh create <repo-git-dir> <sha> <snapshot> <ws-dir>
#   ws.sh run    <ws-dir> <commande...>
#   ws.sh switch <ws-dir>   bascule l'espace d'overlayfs vers tsrc-fs (FUSE), en gardant ses
#                           modifications : nécessaire pour renommer un dossier venu de la base
#                           (overlayfs non privilégié renvoie EXDEV, cf. bench 0007).
#
# TSRC_LAYERS="target=/chemin/base-chaude node_modules=/autre" : couches d'artefacts supplémentaires,
# montées en overlay sur $WORK/<dossier> avec une base chaude partagée en lecture seule.
set -euo pipefail
WORK=${TSRC_WORK:-/tmp/tsrc-work}

create() {
  local gitdir=$1 sha=$2 lower=$3 ws=$4
  mkdir -p "$ws"/{u,w,git} "$WORK"
  # Répertoire git propre à l'espace, partageant objets et refs avec le dépôt (comme un worktree).
  echo "$sha" > "$ws/git/HEAD"
  realpath "$gitdir" > "$ws/git/commondir"
  echo "$WORK/.git" > "$ws/git/gitdir"
  echo "gitdir: $ws/git" > "$ws/u/.git"
  printf '%s\n' "$sha" > "$ws/sha"; realpath "$lower" > "$ws/lower"
  # Index construit depuis l'arbre, puis rafraîchi une fois dans l'espace (stat des fichiers).
  GIT_DIR="$ws/git" git read-tree "$sha"
  run "$ws" git update-index -q --refresh >/dev/null || true
}

switch() {
  local ws=$1
  [ "$(cat "$ws/backend" 2>/dev/null)" = fuse ] && return 0
  # Format overlayfs -> format tsrc-fs : un whiteout (périphérique 0/0) devient un marqueur .wh.<nom> ;
  # un dossier opaque masque toutes les entrées de la base qu'il ne contient pas.
  unshare -r python3 -I - "$ws/u" "$(cat "$ws/lower")" <<'PY'
import os, stat, sys
upper, lower = sys.argv[1], sys.argv[2]
for d, dirs, files in os.walk(upper):
    rel = os.path.relpath(d, upper)
    for n in files + dirs:
        p = os.path.join(d, n)
        st = os.lstat(p)
        if stat.S_ISCHR(st.st_mode) and st.st_rdev == 0:
            os.remove(p)
            open(os.path.join(d, ".wh." + n), "w").close()
    try:
        opaque = os.getxattr(d, "user.overlay.opaque") == b"y"
    except OSError:
        opaque = False
    base = os.path.normpath(os.path.join(lower, rel))
    if opaque and os.path.isdir(base):
        present = set(os.listdir(d))
        for n in os.listdir(base):
            if n not in present:
                open(os.path.join(d, ".wh." + n), "w").close()
        os.removexattr(d, "user.overlay.opaque")
PY
  echo fuse > "$ws/backend"
}

run() {
  local ws=$1; shift
  local lower; lower=$(cat "$ws/lower")
  if [ "$(cat "$ws/backend" 2>/dev/null)" = fuse ]; then
    run_fuse "$ws" "$lower" "$@"
    return
  fi
  # Monte en root dans un namespace, puis redescend vers l'utilisateur réel dans un namespace imbriqué.
  unshare -rm sh -c '
    # Avec "volatile", le noyau laisse un marqueur dans workdir qui interdit de remonter :
    # workdir est jetable, on le vide à chaque montage.
    rm -rf "$2/w" && mkdir "$2/w"
    mount -t overlay o -o "lowerdir=$1,upperdir=$2/u,workdir=$2/w,userxattr,volatile" "$3" || exit 97
    for l in $TSRC_LAYERS; do
      d=${l%%=*}; base=${l#*=}
      mkdir -p "$3/$d" "$2/layers/$d/u" && rm -rf "$2/layers/$d/w" && mkdir "$2/layers/$d/w"
      mount -t overlay o -o "lowerdir=$base,upperdir=$2/layers/$d/u,workdir=$2/layers/$d/w,userxattr,volatile" "$3/$d" || exit 98
    done
    cd "$3"; shift 3
    exec unshare -U --map-user="$UID_REAL" --map-group="$GID_REAL" -- "$@"
  ' sh "$lower" "$ws" "$WORK" "$@"
}
run_fuse() {
  local ws=$1 lower=$2; shift 2
  # tsrc-fs se monte au même chemin, dans le même genre de namespace ; il est démonté à la fin.
  unshare -rm sh -c '
    "$TSRC_FS" "$1" "$2/u" "$3" & fs=$!
    i=0; until mountpoint -q "$3"; do i=$((i + 1)); [ $i -gt 500 ] && exit 97; sleep 0.01; done
    for l in $TSRC_LAYERS; do
      d=${l%%=*}; base=${l#*=}
      mkdir -p "$3/$d" "$2/layers/$d/u" && rm -rf "$2/layers/$d/w" && mkdir "$2/layers/$d/w"
      mount -t overlay o -o "lowerdir=$base,upperdir=$2/layers/$d/u,workdir=$2/layers/$d/w,userxattr,volatile" "$3/$d" || exit 98
    done
    work=$3; cd "$work"; shift 3
    unshare -U --map-user="$UID_REAL" --map-group="$GID_REAL" -- "$@"; rc=$?
    cd /
    for l in $TSRC_LAYERS; do umount "$work/${l%%=*}"; done
    fusermount3 -u "$work" 2>/dev/null || umount "$work"; wait "$fs" 2>/dev/null
    exit $rc
  ' sh "$lower" "$ws" "$WORK" "$@"
}

UID_REAL=$(id -u); GID_REAL=$(id -g)
export UID_REAL GID_REAL TSRC_LAYERS=${TSRC_LAYERS:-} TSRC_FS=${TSRC_FS:-/tmp/tsrc-target/release/tsrc-fs}

case ${1:-} in
  create) shift; create "$@" ;;
  run) shift; run "$@" ;;
  switch) shift; switch "$@" ;;
  *) echo "usage: ws.sh create|run|switch ..." >&2; exit 2 ;;
esac

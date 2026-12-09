#!/usr/bin/env bash
# Prototype d'espace de travail universel (item 1i) :
#   - overlayfs sur un snapshot partagé, monté au MÊME chemin pour tous les agents ($WORK) ;
#   - l'agent tourne avec l'utilisateur réel (pas root) ;
#   - un vrai `.git` dans l'espace, qui pointe vers le stockage d'objets partagé, sans checkout.
#
# Usage :
#   ws.sh create <repo-git-dir> <sha> <snapshot> <ws-dir>
#   ws.sh run    <ws-dir> <commande...>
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

run() {
  local ws=$1; shift
  local lower; lower=$(cat "$ws/lower")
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
UID_REAL=$(id -u); GID_REAL=$(id -g)
export UID_REAL GID_REAL TSRC_LAYERS=${TSRC_LAYERS:-}

case ${1:-} in
  create) shift; create "$@" ;;
  run) shift; run "$@" ;;
  *) echo "usage: ws.sh create|run ..." >&2; exit 2 ;;
esac

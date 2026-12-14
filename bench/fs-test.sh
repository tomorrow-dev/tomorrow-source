#!/usr/bin/env bash
# Common agent operations on tsrc-fs, then a remount to check that the layer persists.
set -euo pipefail
FS=${TSRC_FS:-/tmp/tsrc-target/release/tsrc-fs}
B=${1:-/tmp/tsrc-bench/base}; T=$(mktemp -d); U=$T/upper; M=$T/mnt
mkdir -p "$U" "$M"
mount_fs() { "$FS" "$B" "$U" "$M" & until mountpoint -q "$M"; do sleep 0.01; done; }
fail() { echo "FAIL: $*"; fusermount3 -u "$M" 2>/dev/null; exit 1; }
first=$(ls "$B" | head -1); dir=$(cd "$B" && ls -d */ | head -1); dir=${dir%/}

mount_fs; cd "$M"
sed -i '1s/^/X/' "$first";            [ "$(head -c1 "$first")" = X ] || fail "sed -i"
mv "$first" moved;                    [ ! -e "$first" ] && [ "$(head -c1 moved)" = X ] || fail "mv file"
rm -r "$dir";                         [ ! -e "$dir" ] || fail "rm -r"
mkdir -p a/b && echo hi > a/b/f;      [ "$(cat a/b/f)" = hi ] || fail "mkdir+write"
ln -s moved L;                        [ "$(head -c1 L)" = X ] || fail "symlink"
: > moved2 && echo z >> moved2;       [ "$(cat moved2)" = z ] || fail "append"
compgen -G '.wh.*' >/dev/null && fail "marker visible"
cd /; fusermount3 -u "$M"

mount_fs
[ ! -e "$M/$first" ] && [ ! -e "$M/$dir" ] || fail "deletions lost on remount"
[ "$(cat "$M/a/b/f")" = hi ] || fail "write lost on remount"
fusermount3 -u "$M"
echo "OK. Agent layer:"; (cd "$U" && find . -mindepth 1 -maxdepth 2 | sort)
rm -rf "$T"

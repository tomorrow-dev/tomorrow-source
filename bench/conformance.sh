#!/usr/bin/env bash
# Pilote de la suite de conformité : mêmes fixtures, mêmes tests, dans une copie normale et dans
# un espace ws.sh ; affiche les comportements qui diffèrent.
set -euo pipefail
D=$(cd "$(dirname "$0")" && pwd); T=/tmp/tsrc-conf
# TSRC_WS="tsrc ws" runs the suite on the Rust implementation instead of the ws.sh prototype.
WS=${TSRC_WS:-$D/ws.sh}
unshare -r rm -rf "$T"; mkdir -p "$T/src"

# Fixtures versionnées : elles forment la base (lowerdir) de l'espace.
cd "$T/src" && git init -q && mkdir -p base/dir base/tree/sub
printf 'line\n' > base/file.txt; printf 'old\n' > base/replace.txt; printf 'src\n' > base/link-src.txt
printf 'i\n' > base/inode.txt; printf 'a\n' > base/dir/a; printf 'b\n' > base/dir/b; printf 't\n' > base/tree/sub/t
printf '#!/bin/sh\necho run\n' > base/script.sh; : > base/lock; : > base/lock2; printf 'w\n' > base/watched.txt
head -c 4096 /dev/zero > base/mmap.bin; head -c 50000000 /dev/zero > base/big.bin
sqlite3 base/db.sqlite 'create table t (x int); insert into t values (1);'
git add -A && git -c user.name=t -c user.email=t@t commit -qm fixtures
SHA=$(git rev-parse HEAD); git clone -q --bare "$T/src" "$T/repo.git"
mkdir "$T/snap" && git -C "$T/repo.git" archive "$SHA" | tar -x -C "$T/snap"

# Copie normale (référence) : un clone complet.
git clone -q "$T/repo.git" "$T/ref"
(cd "$T/ref" && python3 -I "$D/conformance.py") > "$T/ref.json"

# Espace tomorrow-source.
if [ -n "${TSRC_WS:-}" ]; then
  $WS create "$T/ws" "$SHA" --repo "$T/repo.git" --snapshot "$T/snap" >/dev/null
else
  $WS create "$T/repo.git" "$SHA" "$T/snap" "$T/ws" >/dev/null  # ws.sh keeps the prototype's arguments
fi
# TSRC_BACKEND=fuse: the same suite on a workspace switched to tsrc-fs.
[ "${TSRC_BACKEND:-}" = fuse ] && $WS switch "$T/ws"
$WS run "$T/ws" python3 -I "$D/conformance.py" > "$T/ws.json"

python3 - "$T/ref.json" "$T/ws.json" <<'EOF'
import json, sys
ref, ws = (json.load(open(p)) for p in sys.argv[1:3])
diff = [k for k in ref if ref[k] != ws.get(k)]
for k in sorted(ref):
    mark = "DIFF" if k in diff else "ok  "
    print(f"{mark} {k:36} ref={json.dumps(ref[k], ensure_ascii=False)[:60]}" + (f"  ws={json.dumps(ws.get(k), ensure_ascii=False)[:60]}" if k in diff else ""))
print(f"\n{len(ref) - len(diff)}/{len(ref)} comportements identiques")
EOF

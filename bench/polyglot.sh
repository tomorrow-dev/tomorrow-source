#!/usr/bin/env bash
# Multi-language compatibility: install and verify in an overlayfs workspace, compared with a
# normal copy of the same repository. Also checks that the build does not pollute the changeset:
# layer files that git does NOT ignore should be absent (or limited to the files the tool really
# changes, such as a lockfile).
# Usage: bench/polyglot.sh [name...]   Minimum priority. Results: $OUT (jsonl).
set -uo pipefail
W=${W:-/tmp/tsrc-poly}; OUT=${OUT:-/tmp/tsrc-poly.jsonl}

# name|url|install|verify
REPOS=(
  "ts-npm|https://github.com/sindresorhus/ky|npm install --no-audit --no-fund --loglevel=error|npx tsc --noEmit"
  "ts-pnpm|https://github.com/unjs/h3|pnpm install --reporter=silent|pnpm exec tsc --noEmit"
  "php-laravel|https://github.com/laravel/laravel@11.x|composer install -q --no-interaction --ignore-platform-req=ext-dom --ignore-platform-req=ext-xml --ignore-platform-req=ext-xmlwriter && cp .env.example .env && php artisan key:generate -q|php artisan about --only=environment"
  "go|https://github.com/spf13/cobra|go mod download|go build ./... && go vet ./..."
  "c-cmake|https://github.com/DaveGamble/cJSON|cmake -S . -B build -DENABLE_CJSON_TEST=On >/dev/null|cmake --build build -j2 >/dev/null && ctest --test-dir build -Q"
  "cpp-cmake|https://github.com/fmtlib/fmt|cmake -S . -B build -DFMT_TEST=OFF >/dev/null|cmake --build build -j2 >/dev/null"
  "java-maven|https://github.com/jhy/jsoup|mvn -q -B dependency:go-offline|mvn -q -B -o -DskipTests package"
  "zig|https://github.com/Hejsil/zig-clap|true|zig build test"
  "perl|https://github.com/perltidy/perltidy|perl Makefile.PL >/dev/null|make >/dev/null && make test >/dev/null"
  "js-bun|https://github.com/unjs/ufo|bun install --silent|bunx tsc --noEmit"
  "python|https://github.com/psf/requests|python3 -m venv .venv && .venv/bin/pip install -q -e .|.venv/bin/python -c 'import requests; print(requests.__version__)'"
)

run() { # dir, command -> "rc duration_s"
  local t0; t0=$(date +%s.%N)
  ( cd "$1" && nice -n19 ionice -c3 bash -c "$2" ) >"$1.log" 2>&1; local rc=$?
  echo "$rc $(echo "$(date +%s.%N) - $t0" | bc | xargs printf '%.1f')"
}

run_overlay() { # base, ws, command -> "rc duration_s"
  local t0; t0=$(date +%s.%N)
  # Mount as root in a namespace, then run the tools as the real user in a nested one, as ws.sh does
  # (as root, tools pick root's home: Maven looks for /root/.m2, Composer and pip complain).
  nice -n19 ionice -c3 unshare -rm sh -c '
    mount -t overlay o -o "lowerdir=$1,upperdir=$2/u,workdir=$2/w,userxattr,volatile" "$2/m" && cd "$2/m" &&
    exec unshare -U --map-user="$4" --map-group="$5" -- bash -c "$3"
  ' sh "$1" "$2" "$3" "$(id -u)" "$(id -g)" >"$2.log" 2>&1; local rc=$?
  echo "$rc $(echo "$(date +%s.%N) - $t0" | bc | xargs printf '%.1f')"
}

mkdir -p "$W"
for entry in "${REPOS[@]}"; do
  IFS='|' read -r name url setup verify <<<"$entry"
  [ $# -gt 0 ] && [[ " $* " != *" $name "* ]] && continue
  base="$W/$name/base"; ref="$W/$name/ref"; ws="$W/$name/ws"
  unshare -r rm -rf "$W/$name"; mkdir -p "$ws"/{u,w,m}
  branch=(); [[ "$url" == *@* ]] && { branch=(-b "${url##*@}"); url=${url%@*}; }
  git clone -q --depth 1 "${branch[@]}" "$url" "$base" || { echo "{\"repo\":\"$name\",\"error\":\"clone\"}" | tee -a "$OUT"; continue; }
  cp -a "$base" "$ref"

  read -r ref_rc ref_s <<<"$(run "$ref" "$setup && $verify")"
  read -r ws_rc ws_s <<<"$(run_overlay "$base" "$ws" "$setup && $verify")"

  # Layer files that git does not ignore: potential pollution of the changeset.
  upper_mb=$(du -sm "$ws/u" | cut -f1)
  upper_files=$(cd "$ws/u" && find . -type f -o -type c | wc -l)
  tracked=$(cd "$ws/u" && find . \( -type f -o -type c \) -printf '%P\n' | git -C "$base" check-ignore --no-index -v -n --stdin \
            | awk -F'\t' '$1 == "::" {print $2}')
  n_tracked=$(printf '%s' "$tracked" | grep -c . || true)
  sample=$(printf '%s' "$tracked" | head -5 | paste -sd, -)
  printf '{"repo":"%s","ref_rc":%s,"ref_s":%s,"ws_rc":%s,"ws_s":%s,"upper_mb":%s,"upper_files":%s,"non_ignored":%s,"non_ignored_sample":"%s"}\n' \
    "$name" "$ref_rc" "$ref_s" "$ws_rc" "$ws_s" "$upper_mb" "$upper_files" "$n_tracked" "$sample" | tee -a "$OUT"
done

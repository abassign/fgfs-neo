#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# fetch-terrascenery.sh — download one or more TerraSync buckets (FG scenery).
#
#   fetch-terrascenery.sh Terrain/e010n40/e011n47
#   fetch-terrascenery.sh Terrain/e010n40/e011n46 Terrain/e010n40/e011n48
#
# Reads the TerraSync server's `.dirindex` for each bucket and downloads the
# files it lists into `${SCENERY_DIR:-/data/scenery}/<bucket>/`. Idempotent:
# files already present with the expected size are skipped.
#
# Env: TERRASYNC_URL (default https://terrasync.b-cdn.net), SCENERY_DIR.
# ---------------------------------------------------------------------------
set -euo pipefail

BASE=${TERRASYNC_URL:-https://terrasync.b-cdn.net}
ROOT=${SCENERY_DIR:-/data/scenery}

if [[ $# -eq 0 ]]; then
    echo "usage: $0 <bucket path> [...]   (e.g. Terrain/e010n40/e011n47)" >&2
    exit 2
fi

for path in "$@"; do
    path=${path%/}
    dest_dir="$ROOT/$path"
    mkdir -p "$dest_dir"
    index=$(curl -fsSL "$BASE/$path/.dirindex")
    printf '%s\n' "$index" >"$dest_dir/.dirindex"
    count=0
    while IFS=: read -r kind name hash size; do
        [[ $kind == f ]] || continue
        dest="$dest_dir/$name"
        if [[ -f $dest && $(stat -c %s "$dest" 2>/dev/null || echo 0) == "$size" ]]; then
            continue
        fi
        curl -fsSL -o "$dest.part" "$BASE/$path/$name"
        mv "$dest.part" "$dest"
        count=$((count + 1))
    done <<<"$index"
    echo "fetch-terrascenery: $path ($count files downloaded)"
done

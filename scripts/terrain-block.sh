#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# terrain-block.sh — a 3x3 block of FG scenery tiles, composed in one scene.
#
#   ./scripts/terrain-block.sh <tile.btg.gz> [out.png] [width] [height]
#
# A valley does not fit in one tile: LOWI + the Nordkette need the neighbours,
# and the airport tile fills the **hole** the terrain tile leaves for it. With
# C156 `fgviewer --obj` takes several tiles: every OBJ carries its own `# gbs`
# ECEF centre and the first tile is the reference frame.
#
# Which tiles are "the neighbours" is read from the data, not from the file
# name: FG's WS2 tiles are 1/4 degree wide in longitude and 1/8 tall, and the
# numeric name (`3138130`) is an index into the 1-degree block
# (simgear/bucket/newbucket.cxx, `gen_index_str`), not an offset. So the script
# decodes the tiles of the directory (cached), reads each `# gbs` centre and
# keeps the 3x3 around the tile you named.
#
# Examples:
#   ./scripts/terrain-block.sh ~/.fgfs/TerraSync/Terrain/e010n40/e011n47/3138130.btg.gz
#   FOCUS=47.26,11.34,590 DIST=2200 ./scripts/terrain-block.sh ... 1920 1080
#
# Variables: DECODE=<decode_binobj>, CACHE=<dir for the decoded OBJs (big: a
#            tile is ~7 MB of text)>, YAW=<deg>, PITCH=<deg>, FOCUS=lat,lon,alt
#            and DIST=<m> for a shot from a given place (default: the airport's
#            own reference point, or the named tile's centre at ALT metres).
# ---------------------------------------------------------------------------
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
DECODE=${DECODE:-$HERE/../build/simgear/simgear/io/decode_binobj}
TILE=${1:?uso: $0 <tile.btg.gz> [out.png] [width] [height]}
OUT=${2:-/tmp/fgviewer-block.png}
W=${3:-1280}
H=${4:-720}
CACHE=${CACHE:-/tmp/fgviewer-tiles}
YAW=${YAW:-20}
PITCH=${PITCH:-14}
ALT=${ALT:-600}

[[ -x $DECODE ]] || { echo "terrain-block: decode_binobj non trovato: $DECODE" >&2; exit 1; }
[[ -x $HERE/target/release/fgviewer ]] || {
  echo "terrain-block: manca il binario; esegui prima (cd renderer && cargo build --release)" >&2
  exit 1
}
[[ -f $TILE ]] || { echo "terrain-block: tile non trovato: $TILE" >&2; exit 1; }

DIR=$(dirname "$TILE")
NAME=$(basename "$TILE" .btg.gz)
mkdir -p "$CACHE"

# decode <name>: `<name>.btg.gz` of the tile's directory -> `$CACHE/<name>.obj`
# (kept between runs; re-decoded only when the tile is newer).
decode() {
  local name=$1 src=$DIR/$1.btg.gz obj=$CACHE/$1.obj
  [[ -f $src ]] || return 1
  if [[ ! -s $obj || $src -nt $obj ]]; then
    echo "terrain-block: decodifico $name ..." >&2
    "$DECODE" "$src" >"$obj"
  fi
}

# Every tile of the directory, so the neighbourhood can be read from the
# `# gbs` centres. Cached: a rerun costs only the shell.
for src in "$DIR"/*.btg.gz; do
  decode "$(basename "$src" .btg.gz)" || true
done

CENTER=$("$HERE/scripts/gbs-to-geod.py" "$CACHE/$NAME.obj")
LAT=${CENTER%%,*}
REST=${CENTER#*,}
LON=${REST%%,*}
# 3x3: +- one tile (1/4 deg lon, 1/8 deg lat) with a small slack.
NEIGHBOURS=$("$HERE/scripts/gbs-to-geod.py" --select "$CACHE" "$LAT" "$LON" 0.126 0.251)

# A **named** tile (`LOWI.btg.gz`, `EP07.btg.gz`: names, not numbers) is detail
# data - the airport fills the hole the terrain tile leaves for it - so the named
# tiles go first and the first of them is the reference frame. The numeric ones
# follow, ordered by position. Both kinds are selected by their `# gbs` centre:
# a named tile belonging to another area is not part of this block.
ARGS=()
FOCUS_OBJ=""
if [[ ! $NAME =~ ^[0-9]+$ ]]; then
  FOCUS_OBJ=$CACHE/$NAME.obj
fi
while IFS= read -r obj; do
  [[ -z $obj ]] && continue
  base=$(basename "$obj" .obj)
  if [[ ! $base =~ ^[0-9]+$ ]]; then
    ARGS+=(--obj "$obj")
    [[ -z $FOCUS_OBJ ]] && FOCUS_OBJ=$obj
  fi
done <<<"$NEIGHBOURS"
while IFS= read -r obj; do
  [[ -z $obj ]] && continue
  base=$(basename "$obj" .obj)
  if [[ $base =~ ^[0-9]+$ ]]; then
    ARGS+=(--obj "$obj")
  fi
done <<<"$NEIGHBOURS"
if [[ ${#ARGS[@]} -eq 0 ]]; then
  echo "terrain-block: nessun tile decodificato" >&2
  exit 1
fi

# Framing: the airport's own reference point when there is an airport tile (its
# `# gbs` origin *is* that point), otherwise the named tile's centre at ALT.
if [[ -z ${FOCUS:-} ]]; then
  if [[ -n $FOCUS_OBJ ]]; then
    FOCUS=$("$HERE/scripts/gbs-to-geod.py" "$FOCUS_OBJ")
  else
    FOCUS="$LAT,$LON,$ALT"
  fi
fi

echo "terrain-block: $((${#ARGS[@]} / 2)) tile (centro $(basename "$TILE")) -> $OUT" >&2
"$HERE/target/release/fgviewer" "${ARGS[@]}" \
  --focus "$FOCUS" --distance-m "${DIST:-2200}" --yaw "$YAW" --pitch "$PITCH" \
  --out "$OUT" --width "$W" --height "$H" --frames 1

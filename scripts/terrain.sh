#!/usr/bin/env bash
# BTG -> OBJ (decode_binobj di SimGear) -> render PNG con fgviewer.
#
#   ./scripts/terrain.sh <file.btg.gz> [out.png] [width] [height]
#
# Esempio (tile aeroporto LOWI da TerraSync):
#   ./scripts/terrain.sh ~/.fgfs/TerraSync/Terrain/e010n40/e011n47/LOWI.btg.gz /tmp/lowi.png
#
# DECODE=/percorso/decode_binobj  per usare un altro build (vedi scripts/env.sh).
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
# shellcheck source=scripts/env.sh
source "$HERE/scripts/env.sh"
BTG=${1:?uso: $0 <file.btg.gz> [out.png] [width] [height]}
OUT=${2:-/tmp/fgviewer-terrain.png}
W=${3:-1280}
H=${4:-800}
OBJ=${OBJ:-/tmp/fgviewer-terrain.obj}

[[ -x $DECODE ]] || { echo "terrain: decode_binobj non trovato: $DECODE" >&2; exit 1; }
[[ -f $BTG ]] || { echo "terrain: tile non trovato: $BTG" >&2; exit 1; }

"$DECODE" "$BTG" >"$OBJ"
"$HERE/target/release/fgviewer" --obj "$OBJ" --out "$OUT" --width "$W" --height "$H" \
  --yaw 35 --pitch 25 --zoom 2.0

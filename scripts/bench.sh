#!/usr/bin/env bash
# Benchmark CPU+GPU dei modelli F0/F1 (offscreen, nessun vsync).
#
#   ./scripts/bench.sh [frames] [width] [height]
#
# Variabili:
#   C172=...    modello AC3D (default: c172-common.ac di fgdata)
#   LOWI=...    tile BTG (default: TerraSync e010n40/e011n47/LOWI.btg.gz)
#   DECODE=...  decode_binobj (default: ../build/simgear/simgear/io/decode_binobj)
#   FRAMES/W/H  default 300 / 1663 / 1274
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
FG_ROOT=${FG_ROOT:-$HERE/../install/flightgear/fgdata}
C172=${C172:-$FG_ROOT/Aircraft/c172p/Models/c172-common.ac}
LOWI=${LOWI:-$HOME/.fgfs/TerraSync/Terrain/e010n40/e011n47/LOWI.btg.gz}
DECODE=${DECODE:-$HERE/../build/simgear/simgear/io/decode_binobj}
FRAMES=${1:-${FRAMES:-300}}
W=${2:-${W:-1663}}
H=${3:-${H:-1274}}

export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release >/dev/null

run() {
  local label=$1 file=$2; shift 2
  if [[ ! -f $file ]]; then
    echo "bench: salto $label (file mancante: $file)"
    return
  fi
  RUST_LOG=info ./target/release/fgviewer "$@" \
    --out "/tmp/fgviewer-bench-${label}.png" --width "$W" --height "$H" --frames "$FRAMES" \
    2>&1 | grep -E "scene \(|upload:|PERF|adapter:" | sed "s/^/[$label] /"
}

run c172 "$C172" --ac "$C172"

if [[ -x $DECODE && -f $LOWI ]]; then
  "$DECODE" "$LOWI" > /tmp/fgviewer-bench-lowi.obj
  run lowi /tmp/fgviewer-bench-lowi.obj --obj /tmp/fgviewer-bench-lowi.obj
else
  echo "bench: salto lowi (serve $DECODE e $LOWI)"
fi

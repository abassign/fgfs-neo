#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# props-dump.sh — salva lo stato delle proprietà di FlightGear su file.
#
# Serve a "congelare" una sessione di FG (compresi i valori JSBSim: aghi,
# spie, impianti) e a rigiocarla nel renderer senza FG acceso:
#
#   ./test/props-dump.sh                       # FG su 127.0.0.1:8080
#   ./test/props-dump.sh 127.0.0.1:8080 /tmp/g91-props.xml
#
# poi:
#   fgviewer … --props-file /tmp/g91-props.xml
# ---------------------------------------------------------------------------
set -euo pipefail
HOST=${1:-127.0.0.1:8080}
OUT=${2:-/tmp/fg-props.xml}
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$HERE"
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release >/dev/null

# L'aereo serve solo per far partire il viewer: le proprietà arrivano da FG.
AIRCRAFT=${AIRCRAFT:-$HOME/fgfs-airplane/G91-R1B_HD/Models/G91-R1B.xml}
ROOT=${ROOT:-$HOME/fgfs-airplane/G91-R1B_HD}

./target/release/fgviewer \
  --aircraft "$AIRCRAFT" --aircraft-root "$ROOT" \
  --fg "$HOST" --no-terrain --no-sky \
  --out /tmp/props-dump.png --width 64 --height 64 \
  --save-props "$OUT" 2>&1 | grep -E "propriet" || true
echo "stato in $OUT ($(grep -c '<' "$OUT" 2>/dev/null || echo 0) nodi)"

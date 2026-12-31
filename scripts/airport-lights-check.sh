#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# airport-lights-check.sh - regression for the 3D airport lights (C232).
#
# Renders LOWI at night over Innsbruck and checks that:
#   1. the airport light generator built real 3D objects from FG's apt.dat
#      (row 100 flags + row 21 PAPI), with edge/centerline/threshold lights;
#   2. the night frame shows the lit runway (enough bright lamp pixels), so
#      the day/night pose gating is actually on at night.
#
#   ./scripts/airport-lights-check.sh
#
# Requires TerraSync at ~/.fgfs/TerraSync and fgdata with Airports/apt.dat.gz.
# ---------------------------------------------------------------------------
set -euo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
# shellcheck source=scripts/env.sh
source "$HERE/scripts/env.sh"
SCENERY=${SCENERY:-$HOME/.fgfs/TerraSync}
OUT=${OUT:-/tmp/airport-lights-check.png}
LOG=/tmp/airport-lights-check.log
W=${W:-1000}
H=${H:-700}
export PATH="$HOME/.cargo/bin:$PATH"

[[ -d $SCENERY ]] || { echo "airport-lights-check: missing scenery $SCENERY" >&2; exit 1; }
[[ -f $FG_ROOT/Airports/apt.dat.gz || -f $FG_ROOT/Airports/apt.dat ]] || {
  echo "airport-lights-check: missing apt.dat in $FG_ROOT/Airports" >&2; exit 1; }
cd "$HERE"
cargo build --release >/dev/null

./target/release/fgviewer \
  --scenery "$SCENERY" --fgdata "$FG_ROOT" --ufo \
  --at 47.25883477,11.33097876,584.5,80 \
  --focus 47.2602,11.3440,585 --distance-m 900 --yaw 330 --pitch 25 --zoom 1 \
  --out "$OUT" --width "$W" --height "$H" --frames 1 \
  --prop "/sim/time/gmt=2026-12-12T21:00:00" >"$LOG" 2>&1

python3 - "$LOG" "$OUT" <<'PY'
import re, sys
import numpy as np
from PIL import Image

log, png = sys.argv[1], sys.argv[2]
text = open(log, encoding="utf-8", errors="replace").read()
m = re.search(
    r"airport lights: (\d+) aeroporti, (\d+) oggetti 3D \(edge (\d+), centerline (\d+), "
    r"soglia (\d+), TDZ (\d+), PAPI (\d+), VASI (\d+), REIL (\d+), avvicinamento (\d+), "
    r"lampeggianti (\d+), eliporti (\d+), wig-wag (\d+)\), (\d+) mesh, (\d+) triangoli",
    text,
)
if not m:
    print("airport-lights-check: FAILED - no airport lights in the log")
    sys.exit(1)
airports, fixtures, edge, center, thr, tdz, papi, vasi, reil, appr, flashers, heli, wigwag, meshes, tris = map(
    int, m.groups()
)
assert airports >= 1 and fixtures > 50, (airports, fixtures)
assert edge > 20 and center > 20 and thr > 5, (edge, center, thr)
assert papi >= 4 and reil >= 1, (papi, reil)
assert appr >= 5, "LOWI 26 ha l'ODALS: almeno 5 lampade di avvicinamento"
assert meshes >= 3 and tris > 1000, "le luci devono essere geometria 3D"

a = np.asarray(Image.open(png).convert("RGB")).astype(float)
bright = (a.max(2) > 120).mean() * 100.0
assert a.max() > 180, "nessuna luce accesa nel frame notturno"
assert bright > 0.3, f"poche luci notturne visibili: {bright:.2f}%"
print(f"airport-lights-check: ok - {fixtures} oggetti 3D, {meshes} mesh, "
      f"{tris} triangoli, {bright:.2f}% pixel luminosi ({png})")
PY

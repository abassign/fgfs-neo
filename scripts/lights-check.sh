#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# lights-check.sh - regression test for the aircraft lights (C174).
#
# Two things have to stay true, and both were false before:
#
#   1. every light the aircraft declares and the sim switches on **reaches the
#      shader**: the budget used to be 8 against the G91's 37, so the cockpit at
#      night was lit in patches and a light that lost the score was
#      indistinguishable from a light that was off;
#   2. lighting the cabin **does** light it (the panel is not black), so a
#      missing driver or a zeroed intensity shows up here instead of by eye.
#
#   ./scripts/lights-check.sh
#   MIN_MEDIAN=4 ./scripts/lights-check.sh     # darker nights allowed
#
# Requires /tmp/fgviewer-test-lowi.obj (prepared by test.sh) and the G91.
# ---------------------------------------------------------------------------
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
G91_DIR=${G91_DIR:-$HOME/fgfs-airplane/G91-R1B_HD}
G91_XML=${G91_XML:-$G91_DIR/Models/G91-R1B.xml}
OBJ=${OBJ:-/tmp/fgviewer-test-lowi.obj}
W=${W:-900}
H=${H:-600}
FRAMES=${FRAMES:-2}
MIN_MEDIAN=${MIN_MEDIAN:-4}
LOG=/tmp/lights-check.log

[[ -s $OBJ ]] || { echo "lights-check: missing $OBJ (run ./test.sh first)" >&2; exit 1; }
export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release >/dev/null

# Night, all the cabin illuminators the G91's systems drive switched on.
FG_LOG_LIGHTS=1 RUST_LOG=info ./target/release/fgviewer \
  --aircraft "$G91_XML" --aircraft-root "$G91_DIR" \
  --obj "$OBJ" --at 47.25883477,11.33097876,584.5,80 \
  --view 0 --look-pitch=-20 \
  --prop "/sim/time/gmt=2026-11-22T21:00:00" \
  --prop "/fdm/jsbsim/systems/lightning/light-red-console=1" \
  --prop "/fdm/jsbsim/systems/lightning/light-red-emer-instrument=1" \
  --prop "/fdm/jsbsim/systems/lightning/light-uv-instrument=1" \
  --out /tmp/lights-check.png --width "$W" --height "$H" --frames "$FRAMES" >"$LOG" 2>&1

python3 - "$LOG" "$MIN_MEDIAN" <<'PY'
import re
import sys
import numpy as np
from PIL import Image

log, min_median = sys.argv[1], float(sys.argv[2])
text = open(log, encoding="utf-8", errors="replace").read()
m = re.search(r"luci: (\d+) nel modello, (\d+) scelte", text)
if not m:
    print("lights-check: FAILED - no light selection in the log (FG_LOG_LIGHTS?)")
    sys.exit(1)
declared, chosen = int(m.group(1)), int(m.group(2))
print(f"lights-check: {declared} luci accese, {chosen} entrate nel frame")
if chosen < declared:
    print("lights-check: FAILED - the budget is dropping lights (MAX_LIGHTS?)")
    sys.exit(1)

lum = np.asarray(Image.open("/tmp/lights-check.png").convert("RGB"), dtype=np.float32).mean(axis=2)
panel = lum[lum.shape[0] // 4 : 3 * lum.shape[0] // 4, lum.shape[1] // 4 : 3 * lum.shape[1] // 4]
median = float(np.median(panel))
print(f"lights-check: mediana del pannello {median:.1f} (minimo {min_median})")
if median < min_median:
    print("lights-check: FAILED - the illuminators do not light the cabin")
    sys.exit(1)
print("lights-check: ok")
PY

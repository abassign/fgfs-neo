#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# precision-check.sh - regression test for big-world precision (C97).
#
# Renders the same scene twice changing ONLY the heading by 0.001 deg (an
# invisible move) and counts pixels changing by more than 20 levels.
#
# A renderer with absolute f32 coordinates ~1,300 m from the origin changes
# thousands of them (0.5%): the panel layers (0.2 mm apart) swap. With the
# f64 floating origin the count is a handful (0.001-0.005%).
#
#   ./scripts/precision-check.sh              # G91 at LOWI, cockpit view
#   MAX_PCT=0.05 ./scripts/precision-check.sh # different threshold
#
# Requires /tmp/fgviewer-test-lowi.obj (prepared by test.sh) and the G91.
# ---------------------------------------------------------------------------
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
G91_DIR=${G91_DIR:-$HOME/fgfs-airplane/G91-R1B_HD}
G91_XML=${G91_XML:-$G91_DIR/Models/G91-R1B.xml}
OBJ=${OBJ:-/tmp/fgviewer-test-lowi.obj}
LAT=${LAT:-47.25883477}
LON=${LON:-11.33097876}
ALT=${ALT:-584.5}
W=${W:-900}
H=${H:-600}
FRAMES=${FRAMES:-3}
MAX_PCT=${MAX_PCT:-0.05}

[[ -s $OBJ ]] || { echo "precision-check: missing $OBJ (run ./test.sh first)" >&2; exit 1; }
export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release >/dev/null

for h in 80 80.001; do
  RUST_LOG=warn ./target/release/fgviewer \
    --aircraft "$G91_XML" --aircraft-root "$G91_DIR" \
    --only Cockpit --view 0 --look-pitch=-40 \
    --obj "$OBJ" --at "$LAT,$LON,$ALT,$h" \
    --out "/tmp/precision-$h.png" --width "$W" --height "$H" --frames "$FRAMES"
done

python3 - "$W" "$H" "$MAX_PCT" <<'PY'
import sys
from PIL import Image, ImageChops
w, h, max_pct = int(sys.argv[1]), int(sys.argv[2]), float(sys.argv[3])
a = Image.open('/tmp/precision-80.png').convert('RGB')
b = Image.open('/tmp/precision-80.001.png').convert('RGB')
px = list(ImageChops.difference(a, b).getdata())
changed = sum(1 for p in px if max(p) > 20)
pct = 100.0 * changed / (w * h)
print(f"precision-check: {changed} pixels changed ({pct:.3f}%) - threshold {max_pct}%")
if pct > max_pct:
    print("precision-check: FAILED - absolute f32 coordinates? see docs/world-precision.md")
    sys.exit(1)
print("precision-check: ok")
PY

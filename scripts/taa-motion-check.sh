#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# taa-motion-check.sh - regression test for the *temporal* class of the
# coplanar-panel defect (C97, docs/world-precision.md §9).
#
# precision-check.sh proves that two *still* renders one thousandth of a degree
# apart agree: that is the depth/precision class. It cannot see the other one.
# The TAA accumulation has **no reprojection** (the history is sampled at the
# same UV), so while the camera moves the history is stale by the per-frame
# displacement and the two layers of an engraved panel are averaged together:
# the "mixing" visible while taxiing, which a still shot never shows.
#
# This script renders the cockpit twice on the SAME final pose:
#
#   sharp : --frames 1                             (no history to be stale)
#   moving: --frames 13 --move-per-frame 0.02,0,0  (1.2 m/s crawl at 60 fps)
#
# and counts the pixels that disagree by more than 20 levels. A second check
# renders the same moving pose with 13 and with 14 frames: the two must be
# identical, otherwise the sub-pixel jitter is *not* being averaged by anything
# (it shifts the whole image every frame: the engraving shimmers).
#
#   ./scripts/taa-motion-check.sh                # G91 at LOWI, cockpit view
#   MAX_PCT=1.5 JITTER_PCT=0.2 ./scripts/taa-motion-check.sh
#
# Measured, G91 cockpit at LOWI, 1200x800 (fg-render, TAA_MOTION_GATE_PX):
#                       ghost (moving vs sharp)   jitter (13 vs 14 frames)
#   no history gate            4.159%                    0.000%
#   history gate only          0.754%                    1.456%
#   gate + jitter gated        0.000%                    0.000%
# The first row's ghost and the second row's jitter are both "the panel
# mixing": the gate fixes the ghost, and gating the jitter fixes the shimmer
# the gate alone had introduced.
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
HDG=${HDG:-80}
W=${W:-1200}
H=${H:-800}
FRAMES=${FRAMES:-13}
STEP=${STEP:-0.02,0,0}
MAX_PCT=${MAX_PCT:-1.5}
JITTER_PCT=${JITTER_PCT:-0.2}

[[ -s $OBJ ]] || { echo "taa-motion-check: missing $OBJ (run ./test.sh first)" >&2; exit 1; }
export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release >/dev/null

shot() {
  RUST_LOG=warn ./target/release/fgviewer \
    --aircraft "$G91_XML" --aircraft-root "$G91_DIR" \
    --only Cockpit --view 0 --look-pitch=-40 \
    --obj "$OBJ" --at "$LAT,$LON,$ALT,$HDG" \
    --out "$1" --width "$W" --height "$H" "${@:2}"
}

shot /tmp/taa-motion-sharp.png --frames 1
shot /tmp/taa-motion-moving.png --frames "$FRAMES" --move-per-frame "$STEP"
shot /tmp/taa-motion-moving2.png --frames "$((FRAMES + 1))" --move-per-frame "$STEP"

python3 - "$W" "$H" "$MAX_PCT" "$JITTER_PCT" <<'PY'
import sys
import numpy as np
from PIL import Image

w, h, max_pct, jitter_pct = (
    int(sys.argv[1]),
    int(sys.argv[2]),
    float(sys.argv[3]),
    float(sys.argv[4]),
)
a = np.asarray(Image.open('/tmp/taa-motion-sharp.png').convert('RGB'), dtype=np.int16)
b = np.asarray(Image.open('/tmp/taa-motion-moving.png').convert('RGB'), dtype=np.int16)
d = np.abs(a - b)
changed = int((d.max(axis=2) > 20).sum())
pct = 100.0 * changed / (w * h)
print(f"taa-motion-check: {changed} pixels changed ({pct:.3f}%) - threshold {max_pct}%")
if pct > max_pct:
    print("taa-motion-check: FAILED - the TAA history is stale while moving?")
    print("  see docs/world-precision.md §9 (TAA_MOTION_GATE_PX in fg-render)")
    sys.exit(1)
# The same moving pose reached in 13 and in 14 frames must be identical: any
# difference is sub-pixel jitter with no history to average it (shimmer).
c = np.asarray(Image.open('/tmp/taa-motion-moving2.png').convert('RGB'), dtype=np.int16)
dj = np.abs(b - c)
jit = int((dj.max(axis=2) > 20).sum())
jit_pct = 100.0 * jit / (w * h)
print(f"taa-motion-check: jitter {jit} pixels ({jit_pct:.3f}%) - threshold {jitter_pct}%")
if jit_pct > jitter_pct:
    print("taa-motion-check: FAILED - the jitter is not being averaged while moving")
    print("  see docs/world-precision.md §9 (jitter only with a history)")
    sys.exit(1)
print("taa-motion-check: ok")
PY

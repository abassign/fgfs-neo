#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# bloom-check.sh - regression test for the emissive glow (C171).
#
# FG reaches the glow of a cockpit lamp with an `<effect>` on a fake 2 m quad
# (`Effects/lights/procedural_light.ac`); we skip that geometry and bleed the
# emissive value instead (`crates/fg-render/src/bloom.rs`). This script proves
# both halves of the contract, on the G91's oil/fuel low-pressure lamps, which
# have `<emission><red>2.0</red>` - i.e. twice white:
#
#   glow : the halo around the lamps gets *brighter* with the pass on
#          (measured: +2.9% mean luminance in the ring, threshold 2%);
#   local: nothing else in the frame changes (measured: 0.000% of the pixels
#          outside the lamp area above 20 levels, threshold 0.05%). A glow that
#          fogs the whole panel would be a regression, not a fix.
#
#   ./scripts/bloom-check.sh
#   GLOW_PCT=2 OUTSIDE_PCT=0.05 ./scripts/bloom-check.sh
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
FRAMES=${FRAMES:-3}
# Lamp area (the low-pressure lamps of the G91's front panel), 1200x800.
BOX=${BOX:-690,330,800,415}
GLOW_PCT=${GLOW_PCT:-2}
OUTSIDE_PCT=${OUTSIDE_PCT:-0.05}

[[ -s $OBJ ]] || { echo "bloom-check: missing $OBJ (run ./test.sh first)" >&2; exit 1; }
export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release >/dev/null

shot() {
  RUST_LOG=warn ./target/release/fgviewer \
    --aircraft "$G91_XML" --aircraft-root "$G91_DIR" \
    --obj "$OBJ" --at "$LAT,$LON,$ALT,$HDG" \
    --view 0 --look-pitch=-25 \
    --prop "/fdm/jsbsim/systems/engine/oil-low-pressure-lg=1" \
    --prop "/fdm/jsbsim/systems/fuel/fuel-low-pressure-lg=1" \
    --out "$1" --width "$W" --height "$H" --frames "$FRAMES"
}

shot /tmp/bloom-on.png
FG_NO_BLOOM=1 shot /tmp/bloom-off.png

python3 - "$BOX" "$GLOW_PCT" "$OUTSIDE_PCT" <<'PY'
import sys
import numpy as np
from PIL import Image

box = tuple(int(v) for v in sys.argv[1].split(','))
glow_pct, outside_pct = float(sys.argv[2]), float(sys.argv[3])

on = np.asarray(Image.open('/tmp/bloom-on.png').convert('RGB'), dtype=np.int16)
off = np.asarray(Image.open('/tmp/bloom-off.png').convert('RGB'), dtype=np.int16)
x0, y0, x1, y1 = box
lum_on = on[y0:y1, x0:x1].astype(np.float32).mean(axis=2)
lum_off = off[y0:y1, x0:x1].astype(np.float32).mean(axis=2)

# The halo candidates: what is neither background nor the lamp core, taken from
# the image *without* the pass so the two measurements cover the same pixels.
halo = (lum_off > 55) & (lum_off < 170)
if not halo.any():
    print("bloom-check: FAILED - no lamp found, is the crop still right?")
    sys.exit(1)
gain = 100.0 * (lum_on[halo].mean() / lum_off[halo].mean() - 1.0)

changed = (np.abs(on - off).max(axis=2) > 20)
mask = np.ones(changed.shape, dtype=bool)
mask[y0:y1, x0:x1] = False
outside = 100.0 * changed[mask].mean()

print(f"bloom-check: halo {gain:+.2f}% (threshold +{glow_pct}%), outside {outside:.3f}% (threshold {outside_pct}%)")
if gain < glow_pct:
    print("bloom-check: FAILED - the emissive does not bleed: is the pass running?")
    sys.exit(1)
if outside > outside_pct:
    print("bloom-check: FAILED - the glow is fogging the scene, not adding a halo")
    sys.exit(1)
print("bloom-check: ok")
PY

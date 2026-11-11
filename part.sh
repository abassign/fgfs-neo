#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# part.sh - look at ONE piece of the G91 (debug tool, C95/C96).
#
# Aircraft XMLs are never edited (that is FlightGear data): filtering happens
# at load time. Two independent, combinable filters:
#
#   * path   -> keep only sub-models whose path contains the text
#               (e.g. `Radio/PTR175.xml`, `LandingGearFrontal`, `Cockpit`);
#   * object -> keep only AC3D meshes whose *name* contains the text
#               (e.g. `PTR175`, `knob_freq`, `gear-front-jack-015`).
#
# The camera frames the piece by itself (no `--focus`: the scene is just that
# piece) and no altitude is involved: the model stays at the origin.
#
#   ./part.sh Radio/PTR175                 # the radio panel, close up
#   ./part.sh PTR175                        # same, by object name
#   ./part.sh knob_freq                     # frequency knobs only
#   ./part.sh Cockpit --object needle       # inside the cockpit, needles only
#   ./part.sh Radio/PTR175 --yaw 120 --pitch 20 --zoom 0.6
#   # same framing with another selection (values from the `framing:` log line)
#   ./part.sh Lateral_panel_left_support --center -2.76,-0.37,0.12 --radius 0.143
#
# Env: G91_XML, G91_DIR, W, H, FRAMES, OPEN, OUT.
# ---------------------------------------------------------------------------
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
G91_DIR=${G91_DIR:-$HOME/fgfs-airplane/G91-R1B_HD}
G91_XML=${G91_XML:-$G91_DIR/Models/G91-R1B.xml}
W=${W:-1200}
H=${H:-800}
FRAMES=${FRAMES:-4}
OPEN=${OPEN:-1}
YAW=${YAW:-325}
PITCH=${PITCH:-18}
ZOOM=${ZOOM:-3.5}      # eye at 3.5 radii: the piece is small

SELECT=""
OBJECT=""
OUT=""
CENTER=""
RADIUS=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --object) OBJECT=$2; shift 2 ;;
    --yaw)    YAW=$2; shift 2 ;;
    --pitch)  PITCH=$2; shift 2 ;;
    --zoom)   ZOOM=$2; shift 2 ;;
    --width)  W=$2; shift 2 ;;
    --height) H=$2; shift 2 ;;
    --out)    OUT=$2; shift 2 ;;
    --center) CENTER=$2; shift 2 ;;
    --radius) RADIUS=$2; shift 2 ;;
    -h|--help) sed -n 2,28p "$0"; exit 0 ;;
    -*) echo "part.sh: unknown option: $1" >&2; exit 2 ;;
    *)  SELECT=$1; shift ;;
  esac
done

[[ -f $G91_XML ]] || { echo "part.sh: model not found: $G91_XML" >&2; exit 1; }
if [[ -z $SELECT && -z $OBJECT ]]; then
  echo "part.sh: need a piece (path) or --object <name>" >&2
  exit 2
fi

NAME=$(printf '%s' "${OBJECT:-$SELECT}" | tr '/ ' '__')
OUT=${OUT:-/tmp/part-$NAME.png}

ARGS=(--aircraft "$G91_XML" --aircraft-root "$G91_DIR"
      --out "$OUT" --width "$W" --height "$H" --frames "$FRAMES"
      --yaw "$YAW" --pitch "$PITCH" --zoom "$ZOOM")
[[ -n $SELECT ]] && ARGS+=(--only "$SELECT")
[[ -n $OBJECT ]] && ARGS+=(--only-object "$OBJECT")
# Same framing with different selections: values are printed in the `framing:`
# log line.
[[ -n $CENTER ]] && ARGS+=("--center=$CENTER")
[[ -n $RADIUS ]] && ARGS+=("--radius=$RADIUS")

export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release >/dev/null

LOG=${LOG:-/tmp/part-$NAME.log}
if ! RUST_LOG=info ./target/release/fgviewer "${ARGS[@]}" >"$LOG" 2>&1; then
  echo "part.sh: fgviewer FAILED (log in $LOG)" >&2
  tail -15 "$LOG" >&2
  exit 1
fi
grep -E "only:|model:|framing:|camera:|PERF|grounding" "$LOG" | sed 's/^/  /'
echo
echo "part.sh: image in $OUT"
if [[ $OPEN != 0 && ( -n ${DISPLAY:-} || -n ${WAYLAND_DISPLAY:-} ) ]]; then
  xdg-open "$OUT" >/dev/null 2>&1 &
fi

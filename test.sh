#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# test.sh — il primo "giro" del renderer: G91 a LOWI.
#
#   ./test.sh              # G91 su LOWI 08 (parti statiche; animazioni al load)
#   FULL=1 ./test.sh       # G91 *completo* (anche cockpit, stive, carrello...)
#   MODE=tail ./test.sh    # solo la coda del G91 (geometria pulita)
#
# Variabili:
#   G91_DIR   cartella aereo (default ~/fgfs-airplane/G91-R1B_HD)
#   G91_XML   modello XML (default $G91_DIR/Models/G91-R1B.xml)
#   LOWI      tile BTG (default TerraSync e010n40/e011n47/LOWI.btg.gz)
#   DECODE    decode_binobj (see scripts/env.sh)
#   OUT       PNG (default /tmp/g91-lowi.png)
#   LAT LON ALT HDG   posizione/heading dell'aereo (default soglia LOWI 08)
#   W H       risoluzione (default 1663x1274)
#   DIST YAW PITCH    camera: distanza [m], azimuth, elevazione
#   FRAMES    frame da misurare (default 10)
#   FG=1      usa lo stato di FlightGear su 127.0.0.1:8080 (posizione/assetto
#             reali) e camera inseguitrice; FG=host:porta per un altro httpd.
#             Con WINDOW=1 lo stato e' riletto ogni 100 ms (aereo che si muove)
#   LIVE=ws|http  trasporto dello stato con FG: websocket mirror (default) o
#             polling /json/ (A/B, vedi docs/CHANGES.md C70)
#   FOLLOW_HEIGHT  altezza camera inseguitrice (default 6 m)
#   WINDOW=1  apre la finestra interattiva (mouse: trascina per orbitare,
#             rotella per zoom, Esc per uscire)
#   OPEN=0    non aprire il PNG (default: apre se c'e' un display)
#   EXTRA     argomenti extra per fgviewer, es. "--prop /controls/gear/gear-down=0"
#   FULL=1    tutte le parti dell'aereo (default 0: niente cabina/serbatoi)
# ---------------------------------------------------------------------------
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
G91_DIR=${G91_DIR:-$HOME/fgfs-airplane/G91-R1B_HD}
G91_XML=${G91_XML:-$G91_DIR/Models/G91-R1B.xml}
LOWI=${LOWI:-$HOME/.fgfs/TerraSync/Terrain/e010n40/e011n47/LOWI.btg.gz}
# shellcheck source=scripts/env.sh
source "$HERE/scripts/env.sh"
OUT=${OUT:-/tmp/g91-lowi.png}
MODE=${MODE:-xml}

LAT=${LAT:-47.25883477}
LON=${LON:-11.33097876}
# Quota del **punto di riferimento** (baricentro), la stessa che FG pubblica in
# `/position/altitude-ft` e che arriva nei pacchetti FGNetFDM. NON è la quota
# dei carrelli: a LOWI il terreno è a 583,10 m (`/position/ground-elev-m`) e il
# baricentro a 584,47 m. Convenzione unica per `--at`, `--fg` e `--jsbsim`
# (R1/C95): se l'aereo affonda o galleggia lo dice il log, riga `appoggio: …`.
ALT=${ALT:-584.5}          # quota del punto di riferimento (m, MSL)
HDG=${HDG:-80}             # pista 08

W=${W:-1663}
H=${H:-1274}
FRAMES=${FRAMES:-10}
FG=${FG:-}
WINDOW=${WINDOW:-0}
FOLLOW_HEIGHT=${FOLLOW_HEIGHT:-6}

export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release >/dev/null

[[ -f $LOWI ]] || { echo "test.sh: tile LOWI non trovata: $LOWI" >&2; exit 1; }
[[ -x $DECODE ]] || { echo "test.sh: decode_binobj non trovato: $DECODE" >&2; exit 1; }

OBJ=${OBJ:-/tmp/fgviewer-test-lowi.obj}
# Re-decode when the tile *or* the decoder changed (the decoder had a
# texcoord-index bug fixed in C67: a stale OBJ renders a mosaic runway).
if [[ ! -s $OBJ || $LOWI -nt $OBJ || $DECODE -nt $OBJ ]]; then
  echo "test.sh: decodifico $(basename "$LOWI") ..."
  "$DECODE" "$LOWI" >"$OBJ"
fi

case "$MODE" in
  tail)
    MODEL_ARGS=(--ac "$G91_DIR/Models/Parts/Tail/tail.ac")
    DIST=${DIST:-12}
    YAW=${YAW:-330}
    PITCH=${PITCH:-15}
    echo "test.sh: MODE=tail (coda G91) a LOWI"
    ;;
  xml)
    DIST=${DIST:-22}
    YAW=${YAW:-330}
    PITCH=${PITCH:-12}
    [[ -f $G91_XML ]] || { echo "test.sh: modello non trovato: $G91_XML" >&2; exit 1; }
    MODEL_ARGS=(--aircraft "$G91_XML" --aircraft-root "$G91_DIR")
    if [[ ${FULL:-0} == 1 ]]; then
      echo "test.sh: G91 COMPLETO (tutte le parti, nessuno --skip) a LOWI"
    else
      # Parti non statiche / interne: escluse finché le animazioni non sono
      # valutate (F2). FULL=1 per includerle tutte.
      MODEL_ARGS+=(
        --skip /Cockpit/ --skip /Stores/ --skip /Accessories/
        --skip /flame --skip /Airbrake/
        --skip /LandingGearFrontal/
      )
      echo "test.sh: G91 (animazioni al load; live se FG=1) a LOWI"
    fi
    ;;
  *)
    echo "test.sh: MODE deve essere xml o tail" >&2
    exit 1
    ;;
esac

COMMON=(
  --obj "$OBJ"
  --at "$LAT,$LON,$ALT,$HDG"
  --focus "$LAT,$LON,$ALT"
  --distance-m "$DIST"
  --yaw "$YAW" --pitch "$PITCH" --zoom 1
  --out "$OUT" --width "$W" --height "$H" --frames "$FRAMES"
)

if [[ $WINDOW == 1 ]]; then
  COMMON+=(--window)
fi

# Argomenti extra per fgviewer, es. EXTRA="--prop /controls/gear/gear-down=0".
if [[ -n ${EXTRA:-} ]]; then
  read -r -a _extra <<<"$EXTRA"
  COMMON+=("${_extra[@]}")
fi

if [[ -n $FG ]]; then
  [[ $FG == 1 ]] && FG=127.0.0.1:8080
  # LIVE=ws (default, websocket /PropertyTreeMirror) oppure LIVE=http (A/B col
  # polling /json/) -- vedi docs/CHANGES.md C70.
  COMMON+=(--fg "$FG" --live "${LIVE:-ws}" --follow --follow-height-m "$FOLLOW_HEIGHT")
  echo "test.sh: stato live da FG http://$FG via ${LIVE:-ws} (camera inseguitrice)"
fi

# Output su file: se fgviewer fallisce (argomenti, GPU, tile) il messaggio non
# deve sparire dentro il filtro dei log.
LOG=${LOG:-/tmp/fgviewer-test.log}
if ! RUST_LOG=info ./target/release/fgviewer "${MODEL_ARGS[@]}" "${COMMON[@]}" >"$LOG" 2>&1; then
  echo "test.sh: fgviewer FALLITO (log completo in $LOG)" >&2
  tail -20 "$LOG" >&2
  exit 1
fi
grep -E "scene:|model:|aircraft placed|grounding:|livery:|dichiarate|adapter:|upload:|PERF|WARN|ERROR" "$LOG" |
  sed 's/^/  /'

echo
"$HERE/scripts/scene-budget.sh" | sed 's/^/  /'

echo "test.sh: immagine in $OUT"
if [[ ${OPEN:-1} != 0 && ( -n ${DISPLAY:-} || -n ${WAYLAND_DISPLAY:-} ) ]]; then
  echo "test.sh: la apro con xdg-open (OPEN=0 per non farlo)"
  xdg-open "$OUT" >/dev/null 2>&1 &
fi

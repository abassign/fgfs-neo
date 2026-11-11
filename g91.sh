#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# g91.sh — il G91 "da solo", senza FlightGear classico.
#
# Avvia il renderer con:
#   * la regia Nasal dell'aereo (timer/listener, come il loop di FG);
#   * la livrea scelta in /sim/G91/liveries/active/id, letta dal catalogo e
#     composta (base + sporco + simboli) come fa la Canvas di FG (C71/C72);
#   * tutte le parti del modello, animazioni valutate a ogni frame.
#
#   ./g91.sh                                   # finestra interattiva (Esc)
#   ./g91.sh --prop /controls/gear/gear-down=0 # animazione forzata a mano
#   ./g91.sh --frames 10 --out /tmp/g91.png    # PNG invece della finestra
#   WINDOW=0 ./g91.sh                          # offscreen (come sopra)
#   FULL=0 ./g91.sh                            # senza cabina/serbatoi (più leggero)
#
# Env: G91_DIR, G91_XML, LOWI, OBJ, LAT/LON/ALT/HDG, DIST/YAW/PITCH, W/H, WINDOW,
#      FULL, OPEN. Il resto è `test.sh`: qui cambiano solo i default "senza FG".
# ---------------------------------------------------------------------------
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)

WINDOW=${WINDOW:-1}
FULL=${FULL:-1}
EXTRA=${EXTRA:-}

# Le opzioni che test.sh legge da variabili: tradotte qui, il resto passa a
# fgviewer così com'è (`--prop …`, `--bake-anim`, …).
while [[ $# -gt 0 ]]; do
  case "$1" in
    --out)    OUT=$2; shift 2 ;;
    --frames) FRAMES=$2; shift 2 ;;
    --width)  W=$2; shift 2 ;;
    --height) H=$2; shift 2 ;;
    --window) WINDOW=1; shift ;;
    *)        EXTRA+=" $1"; shift ;;
  esac
done

echo "g91.sh: G91 standalone (nessun FG collegato): finestra=$WINDOW completo=$FULL"
WINDOW="$WINDOW" FULL="$FULL" EXTRA="$EXTRA" FG= OPEN=${OPEN:-0} \
  OUT=${OUT:-/tmp/g91-lowi.png} FRAMES=${FRAMES:-10} W=${W:-1663} H=${H:-1274} \
  "$HERE/test.sh"

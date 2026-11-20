#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# scene-budget.sh — il numero di mesh della scena è una misura.
#
# Legge l'ultimo log di `test.sh` (o quello in $LOG), prende `scene: N mesh` e lo
# confronta con `scripts/scene-baseline.txt`. Oltre il 5% **avvisa** (non fallisce:
# la composizione cambia legittimamente quando la regia Nasal migliora — vedi
# docs/nasal-rust.md §2.g). Per accettare un cambio voluto:
#
#   SCENE_BASELINE_UPDATE=1 ./test.sh
# ---------------------------------------------------------------------------
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
LOG=${LOG:-/tmp/fgviewer-test.log}
BASE="$HERE/scripts/scene-baseline.txt"
TOL=${TOL:-5}   # percento

now=$(grep -oE "scene: [0-9]+ mesh" "$LOG" 2>/dev/null | tail -1 | grep -oE "[0-9]+")
[[ -z ${now:-} ]] && { echo "scene-budget: nessun 'scene: N mesh' in $LOG"; exit 0; }

if [[ ${SCENE_BASELINE_UPDATE:-0} == 1 || ! -f $BASE ]]; then
    printf 'scene-budget: baseline -> %s\n' "$now"
    if [[ ${FULL:-0} == 1 ]]; then
        echo "${was_reduced:-$now} $now" >"$BASE"
    else
        echo "$now ${was_full:-0}" >"$BASE"
    fi
    exit 0
fi

# Due baseline: modello **ridotto** (`test.sh`, default) e **completo**
# (`FULL=1`, che include cabina/serbatoi/accessori). Confrontare i due numeri fra
# loro è un errore che è già stato fatto una volta (era un `FULL=1` trapelato).
read -r was_reduced was_full <"$BASE"
if [[ ${FULL:-0} == 1 ]]; then was=${was_full:-$was_reduced}; else was=${was_reduced}; fi
delta=$(( now - was ))
abs=${delta#-}
pct=$(( abs * 100 / (was > 0 ? was : 1) ))
if (( pct > TOL )); then
    printf 'scene-budget: %s mesh -> %s (%+d, %d%%): oltre la tolleranza del %d%%\n' \
        "$was" "$now" "$delta" "$pct" "$TOL"
    echo "scene-budget: se il cambio è voluto, SCENE_BASELINE_UPDATE=1 ./test.sh" >&2
    exit 0   # avviso, non fallimento (vedi intestazione)
fi
printf 'scene-budget: %s mesh (baseline %s, %+d%%)\n' "$now" "$was" "$(( delta * 100 / (was > 0 ? was : 1) ))"

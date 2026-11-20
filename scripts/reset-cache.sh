#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# reset-cache.sh — cosa va azzerato, e quando.
#
# Il renderer e la regia Nasal usano **sei** cache. Ognuna nasconde una classe
# diversa di regressione: tenere una cache vecchia mentre si cambia il codice che
# l'ha prodotta fa sembrare "a posto" qualcosa che non lo è (o "rotto" qualcosa
# che invece è cambiato di proposito).
#
#   ./scripts/reset-cache.sh                 # elenca cosa c'e' (non tocca nulla)
#   ./scripts/reset-cache.sh --all           # sposta TUTTO in /tmp/fg-cache-<data>
#   ./scripts/reset-cache.sh --fdm           # solo la cache di JSBSim
#   ./scripts/reset-cache.sh --livery        # solo le texture di livrea
#   ./scripts/reset-cache.sh --profile       # solo il profilo FG (~/.fgfs/aircraft-data)
#   ./scripts/reset-cache.sh --tile          # solo l'OBJ decodificato da LOWI
#   DRY=1 ./scripts/reset-cache.sh --all     # mostra cosa sposterebbe
#
# Non cancella: **sposta** in /tmp/fg-cache-<data-ora>/ (recuperabile). Per
# cancellare davvero si fa a mano, dopo aver guardato.
# ---------------------------------------------------------------------------
set -uo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
CACHE_ROOT=${XDG_CACHE_HOME:-$HOME/.cache}/fg-renderer/jsbsim
FG_HOME=${FG_HOME:-$HOME/.fgfs}
TILE=/tmp/fgviewer-test-lowi.obj
STAMP=$(date +%Y%m%d-%H%M%S)
DEST=/tmp/fg-cache-$STAMP
DRY=${DRY:-0}

want_fdm=0 want_livery=0 want_profile=0 want_tile=0
case ${1:-} in
    --all)     want_fdm=1 want_livery=1 want_profile=1 want_tile=1 ;;
    --fdm)     want_fdm=1 ;;
    --livery)  want_livery=1 ;;
    --profile) want_profile=1 ;;
    --tile)    want_tile=1 ;;
    "")        ;;
    *)         echo "reset-cache: opzione sconosciuta: $1" >&2; exit 2 ;;
esac

show() { # show <etichetta> <percorso>
    if [[ -e $2 ]]; then
        printf '  %-26s %8s  %s\n' "$1" "$(du -sh "$2" 2>/dev/null | cut -f1)" "$2"
    else
        printf '  %-26s %8s  %s\n' "$1" "-" "$2"
    fi
}

move() { # move <etichetta> <percorso>
    [[ -e $2 ]] || return 0
    if [[ $DRY == 1 ]]; then
        echo "  (dry) sposterei $2"
        return 0
    fi
    mkdir -p "$DEST"
    mv "$2" "$DEST/" && echo "  spostato $2 -> $DEST/"
}

echo "cache del renderer:"
show "FDM JSBSim (seed/classi)" "$CACHE_ROOT"
show "livree composte"           "$HERE/assets/cache/livery"
show "miniature dei pezzi"       "$HERE/assets/cache/thumbs"
show "profilo FG (aircraft-data)" "$FG_HOME/aircraft-data"
show "tile LOWI decodificato"    "$TILE"

if (( !want_fdm && !want_livery && !want_profile && !want_tile )); then
    cat <<'EOF'

Nessuna opzione: non tocco niente. Cosa azzerare **quando** (docs/backlog.md):

  --fdm      cambi il livello delle proprietà / la lista `<output>` / i seed:
             `*.seed`, `*-classes.json` e soprattutto `*-unrunnable.txt`
             (un verdetto negativo in cache nasconde un modello che ora parte);
  --livery   tocchi la regia Nasal di livrea/Canvas o i materiali;
  --profile  provi `--nasal-core`: `fgdata/Nasal/aircraft.nas` **scrive**
             `~/.fgfs/aircraft-data/<aereo>.xml` (timer 60 s) e quella stato
             rende le esecuzioni non riproducibili. Con FG_HOME puntato a una
             cartella usa-e-getta (`FG_HOME=/tmp/fg-home ./target/release/fgviewer …`)
             il profilo vero non viene toccato;
  --tile     cambia il decoder o il tile LOWI (test.sh lo rigenera da solo,
             ma un OBJ vecchio è la prima cosa da sospettare).

Ricorda: prima di un A/B **tutte** le cache devono essere nello stesso stato
(`--all`), altrimenti si confrontano due configurazioni, non due versioni.
EOF
    exit 0
fi

(( want_fdm ))     && move "FDM JSBSim"            "$CACHE_ROOT"
(( want_livery ))  && move "livree composte"       "$HERE/assets/cache/livery"
(( want_livery ))  && move "miniature dei pezzi"   "$HERE/assets/cache/thumbs"
(( want_profile )) && move "profilo FG"            "$FG_HOME/aircraft-data"
(( want_tile ))    && move "tile LOWI"             "$TILE"
echo "fatto (destinazione: $DEST)"

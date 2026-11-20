#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# check-all.sh — tutti i cancelli, in ordine, con un riassunto finale.
#
# Un solo comando per sapere se il repository è sano: formattazione, clippy,
# test, i due cancelli di architettura (dimensioni e dipendenze), il confronto
# differenziale di Nasal contro l'oracolo C, la copertura del parser, lo smoke
# render e — se richiesto — le prestazioni e il caricamento del G91.
#
#   ./scripts/check-all.sh              # veloce (~1-2 min)
#   FULL=1 ./scripts/check-all.sh       # + bench Nasal + G91 a LOWI (test.sh)
#   BENCH=1 ./scripts/check-all.sh      # solo + bench Nasal
#
# Ogni passo stampa una riga "ok"/"FAIL"; l'exit code è 0 solo se sono tutti ok.
# ---------------------------------------------------------------------------
set -uo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
cd "$HERE"
export PATH="$HOME/.cargo/bin:$PATH"
FULL=${FULL:-0}
BENCH=${BENCH:-0}

declare -a failed=()
step() { # step <nome> <comando…>
    local name=$1
    shift
    printf '  %-34s' "$name"
    if out=$("$@" 2>&1); then
        printf 'ok\n'
    else
        printf 'FAIL\n'
        printf '%s\n' "$out" | tail -12 | sed 's/^/      /'
        failed+=("$name")
    fi
}

printf 'cancelli di struttura\n'
step "fmt"        cargo fmt --all -- --check
step "clippy"     cargo clippy --workspace --all-targets -- -D warnings
step "test"       cargo test --workspace --quiet
step "check-size" ./scripts/check-size.sh
step "check-layers" ./scripts/check-layers.sh

printf 'Nasal\n'
step "nasal-diff (oracolo C)" ./scripts/nasal-diff.sh
step "nasal-parse (510/511)" ./scripts/nasal-parse.sh

printf 'render\n'
step "smoke (C172 offscreen)" ./scripts/smoke.sh

if [[ $BENCH == 1 || $FULL == 1 ]]; then
    printf 'prestazioni\n'
    step "nasal-bench" env REPS=3 PARSE=0 ./scripts/nasal-bench.sh
fi

if [[ $FULL == 1 ]]; then
    printf 'G91 a LOWI (visivo)\n'
    # `FULL=0` esplicito: `check-all FULL=1` significa "fai anche i test lenti",
    # non "carica l'aereo completo". Senza, `test.sh` leggeva FULL=1
    # dall'ambiente e includeva cabina/serbatoi (3 223 mesh invece di 1 760):
    # il `scene-budget` l'ha visto come un salto del 45%.
    step "test.sh (10 frame, PERF)" env OPEN=0 FULL=0 ./test.sh
fi

echo
if [[ ${#failed[@]} -eq 0 ]]; then
    echo "check-all: tutto ok"
    exit 0
fi
echo "check-all: ${#failed[@]} falliti -> ${failed[*]}"
exit 1

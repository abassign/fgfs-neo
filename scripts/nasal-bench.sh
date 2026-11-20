#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# nasal-bench.sh — prestazioni di `fg-nasal` contro l'oracolo C (SimGear).
#
# Lo stesso sorgente `.nas` viene eseguito dai due interpreti: il confronto è
# quindi a parità di lavoro, non a parità di intenzioni. Ogni benchmark è un
# ciclo grande abbastanza da rendere trascurabile l'avvio del processo (misurato:
# ~1 ms). Si riporta il **migliore di N giri**, in millisecondi e come rapporto
# C/Rust.
#
#   ./scripts/nasal-bench.sh                 # tutti i test/nasal-bench/*.nas
#   REPS=5 ./scripts/nasal-bench.sh          # più giri (default 3)
#   ./scripts/nasal-bench.sh percorso.nas    # un solo file
#
# Variabili:
#   ORACLE   percorso di nasal-bin (default /tmp/nasal-oracle/nasal-bin)
#   BUILD    1 = ricompila l'oracolo dai sorgenti SimGear
#   REPS     giri per benchmark (default 3)
#   PARSE    1 = misura anche il parsing dei .nas veri (default 1)
# ---------------------------------------------------------------------------
set -uo pipefail

# shellcheck source=scripts/env.sh
source "$(dirname "${BASH_SOURCE[0]}")/env.sh"
ORACLE=${ORACLE:-/tmp/nasal-oracle/nasal-bin}
BUILD=${BUILD:-0}
REPS=${REPS:-3}
PARSE=${PARSE:-1}

if [[ $BUILD == 1 || ! -x $ORACLE ]]; then
  S="$SIMGEAR_DIR/simgear/nasal"
  [[ -d $S ]] || { echo "sorgenti Nasal non trovati: $S" >&2; exit 1; }
  mkdir -p "$(dirname "$ORACLE")"
  gcc -O2 -DSOURCE_DIR="\"$(dirname "$ORACLE")\"" -o "$ORACLE" \
    "$S/nasal-bin.c" "$S/lex.c" "$S/parse.c" "$S/codegen.c" "$S/code.c" \
    "$S/lib.c" "$S/string.c" "$S/hash.c" "$S/vector.c" "$S/gc.c" "$S/misc.c" \
    "$S/mathlib.c" "$S/bitslib.c" "$S/utf8lib.c" "$S/iolib.c" "$S/unixlib.c" \
    "$S/threadlib.c" "$S/thread-posix.c" \
    -I"$S" -I"$SIMGEAR_DIR" -lpthread -lm || exit 1
fi

export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release -p fg-nasal >/dev/null || exit 1
RUST=./target/release/nasal-rs

if [[ $# -gt 0 ]]; then
  files=("$@")
else
  files=(test/nasal-bench/*.nas)
fi

# ms di un comando, migliore di REPS giri.
best_ms() {
  local best=999999999 t0 t1 dt
  for _ in $(seq "$REPS"); do
    t0=$(date +%s%N)
    "$@" >/dev/null 2>&1
    t1=$(date +%s%N)
    dt=$(( (t1 - t0) / 1000000 ))
    (( dt < best )) && best=$dt
  done
  echo "$best"
}

printf '%-22s %10s %10s %8s\n' "benchmark" "C (ms)" "Rust (ms)" "C/Rust"
printf '%-22s %10s %10s %8s\n' "----------------------" "----------" "----------" "--------"
for f in "${files[@]}"; do
  [[ -f $f ]] || continue
  c=$(best_ms "$ORACLE" "$f")
  r=$(best_ms "$RUST" "$f")
  # Il rapporto dice quante volte il Rust è più lento (>1) o più veloce (<1).
  ratio=$(python3 -c "print(f'{$r/max($c,1):.2f}')" 2>/dev/null || echo "?")
  printf '%-22s %10s %10s %8s\n' "$(basename "$f" .nas)" "$c" "$r" "$ratio"
done

if [[ $PARSE == 1 ]]; then
  echo
  dirs=("$AIRCRAFT_ROOT" "$FG_ROOT/Nasal")
  mapfile -t all < <(for d in "${dirs[@]}"; do find "$d" -name '*.nas' -type f 2>/dev/null; done)
  echo "parsing di ${#all[@]} .nas reali (solo parse, nessuna esecuzione)"
  declare -A mis
  for impl in C Rust; do
    if [[ $impl == C ]]; then cmd="$ORACLE --parse-only"; else cmd="$RUST --parse-only"; fi
    t0=$(date +%s%N)
    for f in "${all[@]}"; do out=$($cmd "$f" 2>&1) || true; done
    t1=$(date +%s%N)
    mis[$impl]=$(( (t1 - t0) / 1000000 ))
  done
  total=${#all[@]}
  printf '  C    %6d ms   (%s us/file)\n' "${mis[C]}" "$(( mis[C] * 1000 / total ))"
  printf '  Rust %6d ms   (%s us/file)\n' "${mis[Rust]}" "$(( mis[Rust] * 1000 / total ))"
  ok=0; bad=0
  for f in "${all[@]}"; do
    if $RUST --parse-only "$f" >/dev/null 2>&1; then ok=$((ok + 1)); else bad=$((bad + 1)); fi
  done
  printf '  parser: %d/%d accettati (%d rifiutati)\n' "$ok" "$total" "$bad"
fi

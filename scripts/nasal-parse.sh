#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# nasal-parse.sh — misura la copertura del parser Nasal sui sorgenti veri.
#
#   ./scripts/nasal-parse.sh                       # aerei + fgdata/Nasal
#   ./scripts/nasal-parse.sh ~/fgfs-airplane       # solo una cartella
#
# Riporta quanti `.nas` il parser Rust accetta e, per i rifiutati, il primo
# errore: è la misura di quanto manca per eseguire gli script degli aerei.
# ---------------------------------------------------------------------------
set -uo pipefail
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
# shellcheck source=scripts/env.sh
source "$HERE/scripts/env.sh"
export PATH="$HOME/.cargo/bin:$PATH"
cd "$HERE"
cargo build --release -p fg-nasal >/dev/null || exit 1
BIN=./target/release/nasal-rs

dirs=("$@")
if [[ ${#dirs[@]} -eq 0 ]]; then
  dirs=("$AIRCRAFT_ROOT" "$FG_ROOT/Nasal")
fi

ok=0
bad=0
declare -a errors=()
for d in "${dirs[@]}"; do
  [[ -d $d ]] || continue
  while IFS= read -r f; do
    if err=$("$BIN" --parse-only "$f" 2>&1); then
      ok=$((ok + 1))
    else
      bad=$((bad + 1))
      errors+=("$f: ${err//$'\n'/ }")
    fi
  done < <(find "$d" -name '*.nas' -type f 2>/dev/null)
done

total=$((ok + bad))
printf 'nasal-parse: %d/%d file parsati (%d rifiutati)\n' "$ok" "$total" "$bad"
if [[ $bad -gt 0 ]]; then
  printf '%s\n' "${errors[@]}" | head -20
fi
[[ $bad == 0 ]]

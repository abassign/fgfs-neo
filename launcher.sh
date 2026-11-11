#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# launcher.sh — avvia il launcher del renderer 2026 nel browser.
#
#   ./launcher.sh                 # compila (se serve) e apre il browser
#   ./launcher.sh --port 8050     # porta diversa
#   ./launcher.sh --open=false    # solo server: http://127.0.0.1:8040/
#   ./launcher.sh --restart       # chiude il launcher attivo e riparte
#   ./launcher.sh --aircraft-root DIR   # aerei da DIR (o si scelgono nella pagina)
#
# Se un launcher risponde già su quella porta non è un errore: quello attivo
# viene **riusato** (e il browser ci va sopra), con il pid nel messaggio.
#
# La pagina offre: scelta aereo (da ~/fgfs-airplane), preset di scena,
# camera, avvio del renderer (finestra o PNG), A/B con FlightGear, avvio di
# FG con httpd, compilazione, preparazione OBJ, log e anteprima.
# ---------------------------------------------------------------------------
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
export PATH="$HOME/.cargo/bin:$PATH"

cd "$HERE"

if ! command -v cargo >/dev/null 2>&1; then
  channel=$(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml)
  echo "launcher.sh: cargo not found (looked in \$PATH and \$HOME/.cargo/bin)." >&2
  echo "launcher.sh: install the toolchain pinned in rust-toolchain.toml:" >&2
  echo "launcher.sh:   rustup toolchain install ${channel:-stable}" >&2
  echo "launcher.sh: then rerun ./launcher.sh" >&2
  exit 1
fi

cargo build --release >/dev/null

# Aggiunge --open solo se non è già stato scelto (es. --open=false).
args=()
if [[ " $* " != *" --open"* ]]; then
  args+=(--open)
fi
exec ./target/release/fg-launcher "${args[@]}" "$@"

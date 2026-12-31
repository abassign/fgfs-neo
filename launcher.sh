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

# Un launcher già attivo viene riusato (stessa porta, stessa pagina), ma dopo
# aver ricompilato quel processo è **vecchio**: continuerebbe a lanciare il
# renderer con le opzioni di prima (per esempio `--obj` invece dello scenario
# di FG). Se il binario è più recente del processo attivo, si passa --restart.
if [[ " $* " != *" --restart"* ]]; then
  bin="$HERE/target/release/fg-launcher"
  mtime=$(stat -c %Y "$bin" 2>/dev/null || echo 0)
  now=$(date +%s)
  while read -r pid; do
    [[ -z $pid ]] && continue
    et=$(ps -o etimes= -p "$pid" 2>/dev/null | tr -d ' ')
    [[ -z $et ]] && continue
    if ((mtime > now - et)); then
      echo "launcher.sh: launcher attivo (pid $pid) più vecchio del binario: riavvio"
      args+=(--restart)
      break
    fi
  done < <(pgrep -f "target/release/fg-launcher" 2>/dev/null || true)
fi

exec ./target/release/fg-launcher "${args[@]}" "$@"

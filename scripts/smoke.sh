#!/usr/bin/env bash
# Smoke test F0: renderizza il C172 stock e verifica che il PNG sia valido.
set -euo pipefail

# shellcheck source=scripts/env.sh
source "$(dirname "${BASH_SOURCE[0]}")/env.sh"
AC=${AC:-$FG_ROOT/Aircraft/c172p/Models/c172-common.ac}
OUT=${OUT:-/tmp/fgviewer-smoke.png}

export PATH="$HOME/.cargo/bin:$PATH"

# Architecture gates (docs/adr/0004): cheap, no build, they fail before the render.
"$HERE/scripts/check-size.sh"
"$HERE/scripts/check-layers.sh"

[[ -f $AC ]] || { echo "smoke: modello non trovato: $AC" >&2; exit 1; }

cd "$HERE"
cargo build --release
./target/release/fgviewer --ac "$AC" --out "$OUT" --width 640 --height 400

python3 - "$OUT" <<'PY'
import struct, sys, pathlib
p = pathlib.Path(sys.argv[1])
data = p.read_bytes()
assert data[:8] == b"\x89PNG\r\n\x1a\n", "firma PNG mancante"
w, h = struct.unpack(">II", data[16:24])
assert (w, h) == (640, 400), f"dimensioni inattese: {w}x{h}"
assert p.stat().st_size > 10_000, "PNG troppo piccolo"
print(f"smoke: ok {p} ({w}x{h}, {p.stat().st_size} byte)")
PY

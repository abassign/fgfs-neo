#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# nasal-diff.sh — confronto differenziale Nasal Rust ↔ Nasal C (SimGear).
#
# L'oracolo è `nasal-bin` compilato dai sorgenti in `simgear/simgear/nasal`
# (nessuna dipendenza oltre a libc/pthread/m): l'interprete Rust deve produrre
# lo **stesso stdout** e lo **stesso codice d'uscita** sugli stessi script.
#
#   ./scripts/nasal-diff.sh                  # tutti i test/nasal/*.nas
#   ./scripts/nasal-diff.sh path/script.nas   # uno o più file
#
# Variabili:
#   ORACLE  percorso di nasal-bin (default /tmp/nasal-oracle/nasal-bin)
#   BUILD   1 = ricompila l'oracolo dai sorgenti SimGear (default 0)
# ---------------------------------------------------------------------------
set -uo pipefail

# shellcheck source=scripts/env.sh
source "$(dirname "${BASH_SOURCE[0]}")/env.sh"
ORACLE=${ORACLE:-/tmp/nasal-oracle/nasal-bin}
BUILD=${BUILD:-0}

if [[ $BUILD == 1 || ! -x $ORACLE ]]; then
  S="$SIMGEAR_DIR/simgear/nasal"
  [[ -d $S ]] || { echo "sorgenti Nasal non trovati: $S" >&2; exit 1; }
  mkdir -p "$(dirname "$ORACLE")"
  echo "compilo l'oracolo C da $S ..."
  gcc -O1 -DSOURCE_DIR="\"$(dirname "$ORACLE")\"" -o "$ORACLE" \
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
  files=(test/nasal/*.nas)
fi

pass=0
fail=0
for f in "${files[@]}"; do
  want=$("$ORACLE" "$f" 2>/tmp/nasal-c.err); wrc=$?
  got=$("$RUST" "$f" 2>/tmp/nasal-rs.err); rc=$?
  if [[ $want == "$got" && $wrc == $rc ]]; then
    pass=$((pass + 1))
    printf '  ok   %s\n' "$f"
  else
    fail=$((fail + 1))
    printf '  FAIL %s (exit C=%d Rust=%d)\n' "$f" "$wrc" "$rc"
    diff <(printf '%s\n' "$want") <(printf '%s\n' "$got") | head -12 | sed 's/^/       /'
    if ! diff -q /tmp/nasal-c.err /tmp/nasal-rs.err >/dev/null; then
      echo "       --- stderr C"; sed 's/^/       /' /tmp/nasal-c.err | head -4
      echo "       --- stderr Rust"; sed 's/^/       /' /tmp/nasal-rs.err | head -4
    fi
  fi
done
echo "nasal-diff: $pass ok, $fail fail"
[[ $fail == 0 ]]

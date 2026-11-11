#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# props-diff.sh — confronta l'albero delle proprietà di FG con il nostro.
#
#   ./scripts/props-diff.sh                        # G91 a LOWI, FG su 127.0.0.1:8080
#   FG=127.0.0.1:8090 AC=G91-R1B DIR=$HOME/fgfs-airplane/G91-R1B_HD ./scripts/props-diff.sh
#
# Cosa fa:
#   1. scarica da FG `/json/?d=DEPTH` e ne estrae le foglie (percorso\tTipo\tvalore);
#   2. carica lo stesso aereo con il nostro Nasal (`--dump-props ""`), idem;
#   3. confronta i **conteggi per sottoalbero** e stampa cosa FG ha e noi no.
#
# Serve a distinguere le proprietà dell'**aereo** (dal -set.xml + include +
# Nasal) da quelle del **motore** (create dai sottosistemi C++ di FG: /fdm,
# /position, /canvas, /environment, /scenery, /sim/rendering, /input, …).
# ---------------------------------------------------------------------------
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
RENDERER=$(dirname "$HERE")
NEW=$(dirname "$RENDERER")

FG=${FG:-127.0.0.1:8080}
AC=${AC:-G91-R1B}
DIR=${DIR:-$HOME/fgfs-airplane/G91-R1B_HD}
XML=${XML:-$DIR/Models/G91-R1B.xml}
DEPTH=${DEPTH:-12}
OUT=${OUT:-/tmp/props-diff}
mkdir -p "$OUT"

echo "props-diff: FG $FG (profondità $DEPTH) …"
curl -sf "http://$FG/json/?d=$DEPTH" -o "$OUT/fg.json"
python3 - "$OUT/fg.json" "$OUT/fg.tsv" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
rows = []
def walk(n):
    p, t, v = n.get('path'), n.get('type'), n.get('value')
    if t and t != '-' and v is not None:
        rows.append(f"{p}\t{t}\t{v}")
    for c in n.get('children') or []:
        walk(c)
walk(d)
open(sys.argv[2], 'w').write('\n'.join(sorted(rows)))
print(f"  foglie FG: {len(rows)}")
PY

echo "props-diff: renderer (Nasal, nessun FG) …"
cd "$RENDERER"
RUST_LOG=info ./target/release/fgviewer --aircraft "$XML" --aircraft-root "$DIR" \
  --dump-props "" --out "$OUT/none.png" --width 160 --height 100 2>&1 |
  grep -E '^\[.*PROP ' | sed 's/^.*PROP //' | sed 's/ = /\t/' | sort > "$OUT/our.tsv"
echo "  foglie nostre: $(grep -c . "$OUT/our.tsv" || true)"

python3 - "$OUT/fg.tsv" "$OUT/our.tsv" <<'PY'
import sys
from collections import Counter
def load(p):
    return [l.split('\t')[0] for l in open(p) if l.strip()]
fg, our = load(sys.argv[1]), load(sys.argv[2])
def group(paths, prefix):
    c = Counter()
    for p in paths:
        if prefix and not p.startswith(prefix):
            continue
        parts = p.split('/')[1:4]
        c['/' + '/'.join(parts[:1])] += 1
    return c
print(f"\n{'radice':28}{'FG':>8}{'noi':>8}   (primo livello)")
fgs, ours = group(fg, ''), group(our, '')
for k in sorted(set(fgs) | set(ours), key=lambda k: -(fgs[k] + ours[k]))[:18]:
    print(f"{k:28}{fgs[k]:8}{ours[k]:8}")
# cosa hanno in comune, per sottoalbero dell'aereo
aerial = [p for p in fg if p.startswith('/sim/' + sys.argv[2].split('/')[-1])]
print(f"\nconfronto fine non automatico: {sys.argv[1]} e {sys.argv[2]} contengono tutto")
PY

echo
echo "File: $OUT/fg.tsv  $OUT/our.tsv"
echo "Suggerimento:  diff <(cut -f1 $OUT/fg.tsv) <(cut -f1 $OUT/our.tsv) | grep '^<' | head"

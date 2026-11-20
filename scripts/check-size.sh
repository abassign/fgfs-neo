#!/usr/bin/env bash
# Enforce the file-size rule of docs/adr/0004 §4.
#
#   - a file that is NOT in the baseline must stay <= 700 lines;
#   - a file that IS in the baseline must not grow (a ratchet). The baseline is
#     lowered every time a file is split, and may be raised only by the exact
#     size of an audited single-purpose change — recorded in
#     docs/adr/0004-modular-architecture.md, never to make room for a feature.
#
# The baseline is a list of "path lines", one per line, comments allowed.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
BASELINE="$HERE/scripts/size-baseline.txt"
HARD=${HARD:-700}

declare -A known=()
if [[ -f $BASELINE ]]; then
    while read -r path lines rest; do
        [[ -z ${path:-} || $path == '#'* || $path == "path" ]] && continue
        known[$path]=$lines
    done <"$BASELINE"
fi

fail=0
count=0
while IFS= read -r file; do
    rel=${file#"$HERE"/}
    n=$(wc -l <"$file")
    count=$((count + 1))
    if [[ -n ${known[$rel]:-} ]]; then
        if ((n > known[$rel])); then
            printf 'OVER   %-58s %5d > %5d (baseline: split it)\n' "$rel" "$n" "${known[$rel]}"
            fail=1
        fi
    elif ((n > HARD)); then
        printf 'OVER   %-58s %5d > %5d\n' "$rel" "$n" "$HARD"
        fail=1
    fi
done < <(find "$HERE/crates" -name '*.rs' -not -path '*/target/*' | sort)

if ((fail)); then
    cat >&2 <<EOF

check-size: a file grew (or a new one is over $HARD lines).
Split it by mechanism (docs/adr/0004 §3, §4). If the growth is one audited
addition (a new match arm, a new argument), raise the baseline by exactly that
and record it in the ADR; a feature must not hide behind the baseline.
EOF
    exit 1
fi
echo "check-size: ok ($count files)"

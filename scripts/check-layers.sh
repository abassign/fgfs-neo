#!/usr/bin/env bash
# Enforce the crate layering of docs/adr/0004 §1.
#
# Reads every crates/*/Cargo.toml, extracts the intra-workspace dependencies
# (entries with `path = "../<crate>"`) and compares them with the allowed table
# below. A dependency that is not allowed fails, unless it is listed as a known
# violation with the migration step that removes it.
set -euo pipefail

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)

# crate -> crates it may depend on (space separated, "*" = any binary)
allowed() {
    case $1 in
        fg-props)    echo "" ;;
        fg-scene)    echo "" ;;
        fg-nasal)    echo "" ;;
        fg-fgdata)   echo "fg-nasal fg-props" ;;
        fg-ac3d)     echo "fg-scene" ;;
        fg-scenery)  echo "fg-scene" ;;
        fg-aircraft) echo "fg-scene fg-fgdata fg-props fg-ac3d fg-scenery" ;;
        fg-navdata)  echo "" ;;
        fg-route)    echo "fg-navdata fg-props" ;;
        fg-assets)   echo "fg-scene fg-nasal fg-props fg-navdata" ;; # split in S4
        fg-sim)      echo "fg-props" ;;
        fg-render)   echo "fg-scene" ;;
        fgviewer)    echo "*" ;;
        fg-launcher) echo "*" ;;
        *)           echo "?unknown-crate" ;;
    esac
}

# Known violations, with the ADR step that will remove them.
#   "dependent -> dependency" step
known_violation() {
    case $1 in
        "fg-sim -> fg-scene")                    echo "S3 (PropMap leaves fg-sim)" ;;
        "fg-assets -> fg-nasal")                 echo "S4 (fg-fgdata)" ;;
        "fg-assets -> fg-props")                 echo "S4 (fg-fgdata)" ;;
        "fg-launcher -> fg-assets")             echo "S4 (fg-aircraft)" ;;
        "fgviewer -> fg-assets")                echo "S4 (fg-aircraft)" ;;
        *)                                       echo "" ;;
    esac
}

fail=0
warn=0
for dir in "$HERE"/crates/*/; do
    crate=$(basename "$dir")
    [[ -f $dir/Cargo.toml ]] || continue
    allow=$(allowed "$crate")
    [[ $allow == "?unknown-crate" ]] && { echo "layers: $crate is not in the ADR 0004 table"; fail=1; continue; }
    # `granted` for a binary crate: everything except other binaries.
    while read -r dep; do
        [[ -z $dep || $dep == "$crate" ]] && continue
        if [[ $allow == "*" ]]; then
            case $dep in fgviewer | fg-launcher) ;; *) continue ;; esac
        else
            for a in $allow; do [[ $a == "$dep" ]] && continue 2; done
        fi
        step=$(known_violation "$crate -> $dep")
        if [[ -n $step ]]; then
            printf 'known  %-18s -> %-12s  (removed in %s)\n' "$crate" "$dep" "$step"
            warn=$((warn + 1))
        else
            printf 'BROKEN %-18s -> %-12s  not allowed by docs/adr/0004\n' "$crate" "$dep"
            fail=1
        fi
    done < <(sed -n 's/^[a-z0-9_-]* *= *{ *path *= *"\.\.\/\([a-z0-9_-]*\)".*/\1/p' "$dir/Cargo.toml")
done

if ((fail)); then
    echo >&2 "check-layers: fix the dependency or update the ADR table (with the migration step)."
    exit 1
fi
echo "check-layers: ok ($warn known violation(s) waiting for their step)"

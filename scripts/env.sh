#!/usr/bin/env bash
# ---------------------------------------------------------------------------
# env.sh — resolves the inputs that are **not** part of this repository.
#
# Sourced by the other scripts, never executed. Every value can be overridden
# from the environment; the defaults only guess the two layouts used so far:
#
#   new/                       the FlightGear working tree (sources, build/,
#     renderer -> ../fgfs-neo    install/ …), with this repo inside it
#   fgfs-neo/                  this repository, checked out anywhere
#
#   FG_ROOT        FlightGear data tree (fgdata/)
#   DECODE         simgear's decode_binobj (WS2 tiles -> OBJ)
#   SIMGEAR_DIR    simgear source tree (nasal-diff.sh)
#   AIRCRAFT_ROOT  aircraft models tree in use (~/fgfs-airplane)
# ---------------------------------------------------------------------------

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
export HERE

# The renderer lives in its own repository: FlightGear is an external input,
# wherever it is (`FG_PREFIX` = …/install/flightgear, `FG_ROOT` = its fgdata).
PREFIXES=(
  "${FG_PREFIX:-}"
  "$HERE/../install/flightgear"
  "$HERE/../new/install/flightgear"
  "${FG_TREE:-}/install/flightgear"
  "$HOME/fgfs/new/install/flightgear"
)

if [[ -z ${FG_ROOT:-} ]]; then
  for prefix in "${PREFIXES[@]}"; do
    if [[ -n $prefix && -d $prefix/fgdata ]]; then FG_ROOT=$prefix/fgdata; break; fi
  done
  FG_ROOT=${FG_ROOT:-$HERE/../install/flightgear/fgdata}
fi
export FG_ROOT

if [[ -z ${DECODE:-} ]]; then
  for c in "$HERE/../build/simgear/simgear/io/decode_binobj" \
           "$HERE/../new/build/simgear/simgear/io/decode_binobj" \
           "${FG_TREE:-}/build/simgear/simgear/io/decode_binobj" \
           "$HOME/fgfs/new/build/simgear/simgear/io/decode_binobj"; do
    if [[ -x $c ]]; then DECODE=$c; break; fi
  done
  DECODE=${DECODE:-$HERE/../build/simgear/simgear/io/decode_binobj}
fi
export DECODE

# The FlightGear working tree (`new/`): sources, build, install, and the
# FG-side scripts (`run_fgfs.sh`, `test/abshot.sh`) the launcher starts.
if [[ -z ${FG_TREE:-} ]]; then
  for c in "$HERE/.." "$HOME/fgfs/new"; do
    if [[ -d $c/install/flightgear ]]; then FG_TREE=$c; break; fi
  done
  FG_TREE=${FG_TREE:-$HOME/fgfs/new}
fi
export FG_TREE

if [[ -z ${SIMGEAR_DIR:-} ]]; then
  for c in "$HERE/../simgear" "$HERE/../new/simgear" "$HOME/fgfs/new/simgear"; do
    if [[ -d $c ]]; then SIMGEAR_DIR=$c; break; fi
  done
  SIMGEAR_DIR=${SIMGEAR_DIR:-$HOME/fgfs/new/simgear}
fi
export SIMGEAR_DIR

AIRCRAFT_ROOT=${AIRCRAFT_ROOT:-$HOME/fgfs-airplane}
export AIRCRAFT_ROOT

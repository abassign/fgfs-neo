# FlightGear Nasal library (vendored)

These files are **copies** of FlightGear's global Nasal library, taken verbatim
from the project's FGData:

```
install/flightgear/fgdata/Nasal/string.nas
install/flightgear/fgdata/Nasal/geo.nas
```

License: GPL-2.0-or-later, like this project (see FlightGear's `COPYING`; the
files keep their own SPDX headers where they have one).

## Why they are here

The renderer embeds FlightGear's Nasal interpreter (`fg-nasal`) and runs the
**aircraft's own scripts** — the same ones FG runs. Those scripts call the
global namespaces `string.*` and `geo.*` (`string.trim`, `string.uc`,
`string.imatch`, `string.scanf`, `geo.Coord.new()`, …). Without them the
callbacks raised `undefined symbol: string|geo`, the aircraft mechanism simply
stopped, and nothing said why.

They are vendored — not read from an installed FGData — for the same reason
`assets/reference/` exists: the renderer must be runnable and reproducible from
its own tree, and the version it was tested against is the one in the
repository. They are embedded at build time (`include_str!` in
`crates/fg-assets/src/nasal_host.rs`) and loaded, in this order, right after the
interpreter is created and **before** the aircraft's scripts:

1. `string.nas`
2. `geo.nas`

## Updating

Re-copy the two files from FGData, then run the whole check set. If upstream adds
a dependency on another library (e.g. `std.nas` with its `Nasal/std/*.nas`
includes, or `math.nas` for its global helpers), add it here **and** to the
`GLOBAL_LIBRARY` list, keeping this note in step.

`std.nas` is deliberately not included yet: nothing we run uses `std.*`, and it
needs `io.include` resolution for `Nasal/std/{hash,string,Vector}.nas`, which the
embedded environment does not have. `canvas`, `gui` and the FG-internal modules
(`aircraft.nas`, `props.nas`, …) are *not* part of this library: they are the
FlightGear application, and the renderer provides its own equivalents.

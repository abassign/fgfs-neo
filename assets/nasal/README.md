# FlightGear Nasal library (vendored)

These files are **copies** of FlightGear's global Nasal library, taken verbatim
from the project's FGData:

```
install/flightgear/fgdata/Nasal/string.nas
install/flightgear/fgdata/Nasal/geo.nas
install/flightgear/fgdata/Nasal/modules.nas
install/flightgear/fgdata/Nasal/controls.nas
install/flightgear/fgdata/Nasal/std.nas
install/flightgear/fgdata/Nasal/std/hash.nas
install/flightgear/fgdata/Nasal/std/string.nas
install/flightgear/fgdata/Nasal/std/Vector.nas
```

Licence: GPL-2.0-or-later, like this project (see FlightGear's `COPYING`; the
files keep their own SPDX headers where they have one).

`constants.nas` is the one file that is **ours**, not a copy: it holds the unit
conversions every aircraft script expects as globals.

## Why they are here

The renderer embeds FlightGear's Nasal interpreter (`fg-nasal`) and runs the
**aircraft's own scripts** — the same ones FG runs. Those scripts call the
global namespaces `string.*`, `geo.*`, `modules.*` and `std.*`
(`string.trim`, `string.scanf`, `geo.Coord.new()`, `modules.Module.load()`,
`std.Vector.new()`). Without them the callbacks raised `undefined symbol`,
the aircraft mechanism simply stopped, and nothing said why:

- `geo` and `string`: the G91's gauges and liveries (`set_livery.nas`);
- `modules`: the aircraft's **module loader** — `load_modules.nas` loads
  `Nasal/autopilot/pilot_assistant.nas` on demand, which is how the G91's pilot
  assistant is compiled in (C164);
- `std`: `pilot_assistant.nas` starts with `std.Vector.new([])`, so without
  `std` the whole file stopped at load and the assistant did not exist. The
  "Set active/idle" button of its menu then had nothing behind it.

They are vendored — not read from an installed FGData — for the same reason
`assets/reference/` exists: the renderer must be runnable and reproducible from
its own tree, and the version it was tested against is the one in the
repository. They are embedded at build time (`include_str!` in
`crates/fg-assets/src/nasal_host.rs`) and loaded, in this order, right after the
interpreter is created and **before** the aircraft's scripts:

1. `constants.nas` (globals: the unit constants)
2. `string.nas` → `globals.string`
3. `geo.nas` → `globals.geo`
4. `modules.nas` → `globals.modules`
5. `std.nas` → `globals.std`

## The `std` includes

`std.nas` is 24 lines and `io.include`s its classes by the path FGData has them:

```nasal
var include_path = "Nasal/std/";
foreach (var file; ["hash", "string", "Vector"])
    io.include(include_path~file~".nas");
```

The embedded tree has no such paths on disk, so `io.include` answers them from
`VENDORED_INCLUDES` (same crate, same build-time `include_str!`) when the file is
not in the search roots. An installed FGData, if one is in the search path, wins:
it is FlightGear's own data.

Two other things make that work, and both are FG's semantics, not a shortcut:

- `io.include` runs the file **in place**, in the including scope
  (`fgdata/Nasal/io.nas`: `call(bind(code, ns, fn), [], nil, ns)`): the `var`s of
  `Nasal/std/Vector.nas` become members of `std`, which is what
  `std.Vector.new` means;
- `io.load_nasal` runs a file **as a module** (`globals.<namespace>` = its
  variables), which is what `modules.Module.load()` reads back.

## Updating

Re-copy the files from FGData, then run the whole check set. If upstream adds a
dependency on another library (e.g. `math.nas` for its global helpers, or another
file included by `std.nas`), add it here **and** to the `GLOBAL_LIBRARY` (or
`VENDORED_INCLUDES`) list, keeping this note in step.

`canvas`, `gui` and the FG-internal modules (`aircraft.nas`, `props.nas`,
`debug.nas`, …) are *not* part of this library: they are the FlightGear
application, and the renderer provides its own equivalents (or declares the gap
in `docs/nasal-api.md`).

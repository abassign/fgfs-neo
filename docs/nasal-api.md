# The Nasal API FlightGear gives an aircraft, and where we stand

The renderer runs the **aircraft's own scripts**, unchanged (AGENTS.md: *reproduce
the engine, not the aircraft*). That only works if the scripts find the API they
were written against. FlightGear's API is two things, and confusing them is what
made a whole afternoon of one-error-at-a-time work (C164):

1. **C++ bindings**, registered in `src/Scripting/` (`NasalSys.cxx` for `setprop`,
   `setlistener`, `settimer`, `io.*`…, `NasalPositioned.cxx` for `geodinfo`,
   `airportinfo`, `findAirportsWithinRange`, the `Coord` objects);
2. **the fgdata Nasal library**, `$FG_ROOT/Nasal/*.nas` (`props`, `globals`,
   `string`, `geo`, `std`, `debug`, `aircraft`, `modules`), which FG loads *before*
   the aircraft's scripts.

A missing name in either one is an `undefined symbol` at load, and the script that
uses it stops **silently from the mechanism's point of view**: the aircraft
"does nothing".

## What we have

Globals installed by `fg-assets/src/nasal_host.rs` (`FgNasalHost::install`):

| global | source in FG | notes |
|---|---|---|
| `setprop`, `getprop` | `NasalSys.cxx` | typed write: a write takes the **node's** type (C163) |
| `setlistener`, `removelistener`, `_setlistener` | `NasalSys.cxx` | path **or node** (C164); `initial` argument supported |
| `settimer`, `maketimer`, `makesingleshot`, `Timer.*` | `SGEventMgr` | a write from a timer wakes the listeners (C160) |
| `logprint` | `NasalSys.cxx` | |
| `_fgcommand`, `addcommand`, `removecommand`, `_cmdarg`, `_interpolate` | `NasalSys.cxx` | stubs, `fgcommand` itself is Nasal (`globals.nas`) |
| `io.include`, `io.readfile`, `io.writefile`, `io.stat`, `io.read_properties`, `io.write_properties`, `io.subdirectories`, `io.is_directory`, `io.is_file`, `io.exists` | `iolib` + `io.nas` | `nasal_io.rs` |
| `stat`, `readln`, `resolvepath`, `finddata`, `directory`, `maketimestamp`, `systime`, `md5` | `iolib` (also as globals) | |
| `geodinfo` | `NasalPositioned.cxx` | **answers `nil`**: no terrain query behind the host yet |
| `isa` | `globals.nas` (pure Nasal) | walks `parents` |
| `srand`, `abort` | `mathlib`/`lib` | |
| namespaces `props`, `props.Node.*`, `props.getNode`, `gui.Dialog`, `io`, `bits`, `math`, `canvas`, `globals`, `string`, `geo`, `modules` | mixed | `string`/`geo`/`modules` are **vendored** from fgdata (`assets/nasal/`) |

`fg-nasal` itself provides the language: `print`, `size`, `keys`, `append`,
`split`, `sprintf`, `typeof`, `die`, `call`, `closure`, `sort`, `find`, … (see
`crates/fg-nasal/src/builtins.rs::NAMES`).

## What we do not have (and what each one costs)

| missing | who needs it | cost of the gap |
|---|---|---|
| `io.load_nasal(path, module)` | the aircraft's **module loader** (`load_modules.nas` → `modules.Module.load()`) | the G91's pilot assistant (`Nasal/autopilot/pilot_assistant.nas`) is never compiled in — it is loaded *on demand* by that loader |
| `airportinfo(icao)`, `findAirportsWithinRange(lat, lon, range)`, `navdb.*` | `pilot_assistant.nas` (airport/runway selection), `pilot_radio_assistant.nas` | the pilot assistant can take off from where it stands but **cannot choose an airport to land at** |
| a real `geodinfo` | `geo.elevation()`, the stand illuminators, `pilot_assistant` (runway elevation) | answer is `nil` — FG's own "no terrain data" — so the callers take their nil branch |
| `aircraft.nas`, `debug.nas`, `std.nas` (as globals) | a few aircraft (G91: `tyresmoke.nas`, `SFOM_83A_01.nas`) | `undefined symbol: aircraft`, `props.dump` |
| `Coord` arithmetic beyond what `geo.nas` does | `pilot_assistant` (`course_to`, `apply_course_distance`) | those are Nasal in `geo.nas` and work already |

## The order that works (measured on the G91)

The G91's pilot assistant is behind four doors, in this order:

```
menu → sim/G91/menu/command → menu.nas → gui.Dialog.new(G91-Pilot-Assistant.xml)
  → button "Set active/idle"  (nasal binding → needs `eval` on the control socket, C164)
    → sim/G91/nasal/modules/set-active-autopilot = 1
      → load_modules.nas (timer, 1 s) → modules.Module.load()
        → io.load_nasal  ← we are here
          → pilot_assistant.nas + pilot_impact_control.nas + pilot_intercept.nas
            → take-off: needs fdm/jsbsim/context/gears/on-ground > 0 (C162, C163)
            → landing:  needs the navdata bindings above
```

So: **`io.load_nasal` is the only thing between us and the take-off automation**;
the landing automation additionally needs the nav database (its own ADR: a port
with an FG-shaped adapter, not a script rewrite).

## Rules, so this never becomes a chase again

1. **Never** add one missing binding because a log line named it. Take the list
   from FG's own sources (`ls src/Scripting/*.cxx`, `ls $FG_ROOT/Nasal/*.nas`),
   diff it against the table above, and implement the batch with a test each.
2. A binding that cannot be honest yet (`geodinfo` without terrain) answers the way
   FG answers **when it has no data** (`nil`) and says so in its doc comment — never
   a plausible-looking number.
3. Every datum the scripts read from the FDM follows one of two bridges
   (`/fdm/jsbsim/**`, or a path the model references — `referenced_paths`), and
   every command the scripts write follows the same rule (C158, C159, C162, C166).

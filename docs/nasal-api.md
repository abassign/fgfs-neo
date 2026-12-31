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
| `io.include`, `io.load_nasal`, `io.readfile`, `io.writefile`, `io.stat`, `io.read_properties`, `io.write_properties`, `io.subdirectories`, `io.is_directory`, `io.is_file`, `io.exists` | `iolib` + `io.nas` | `nasal_io.rs`. `io.include` runs the file **in the including scope** and `io.load_nasal` **as a module** (`globals.<ns>` = its `var`s): both happen *inside* the call, in `fg-nasal/src/host_bridge.rs` |
| `stat`, `readln`, `resolvepath`, `finddata`, `directory`, `maketimestamp`, `systime`, `md5` | `iolib` (also as globals) | |
| `geodinfo`, `geodtocart`, `carttogeod` | `NasalPositioned.cxx` | `nasal_positioned.rs`. `geodinfo` **answers `nil`** (no terrain query behind the host yet); the two conversions are SimGear's WGS84 ↔ ECEF, and `geo.Coord` is built on them |
| `isa` | `globals.nas` (pure Nasal) | walks `parents` |
| `srand`, `abort` | `mathlib`/`lib` | |
| namespaces `props`, `props.Node.*`, `props.getNode`, `gui.Dialog`, `io`, `bits`, `math`, `canvas`, `globals`, `string`, `geo`, `modules`, `std` | mixed | `string`/`geo`/`modules`/`std` are **vendored** from fgdata (`assets/nasal/`; `std` includes `Nasal/std/{hash,string,Vector}.nas`, embedded) |

`fg-nasal` itself provides the language: `print`, `size`, `keys`, `append`,
`split`, `sprintf`, `typeof`, `die`, `call`, `closure`, `sort`, `find`, … (see
`crates/fg-nasal/src/builtins.rs::NAMES`).

## What we do not have (and what each one costs)

| missing | who needs it | cost of the gap |
|---|---|---|
| ~~`airportinfo`, `findAirportsWithinRange`~~ — **done** (C169: `navdata.rs`, airports+runways), and with them `navinfo`, `findNavaidsWithinRange`, `findNavaidsByID`, `findFixesByID` (C170: navaids, fixes, airways). `navdb.*` is fgdata's own Nasal, not a binding | `pilot_assistant.nas` (airport/runway selection), `pilot_radio_assistant.nas` | — |
| ~~`/sim/airport/closest-airport-id`, `airportinfo`, `findAirportsWithinRange`~~ — **done** (C169, ADR 0007): `fg-assets/src/navdata.rs` reads FG's `Airports/apt.dat.gz` in the background and the host answers from it | `pilot_assistant.nas` phase 10.0 | — |
| a real `geodinfo` | `geo.elevation()`, the stand illuminators, `pilot_assistant` (runway elevation) | answer is `nil` — FG's own "no terrain data" — so the callers take their nil branch |
| `aircraft.nas`, `debug.nas` (as globals) | a few aircraft (G91: `tyresmoke.nas`, `SFOM_83A_01.nas`) | `undefined symbol: aircraft`, `props.dump` |
| the **nav radio** (`/instrumentation/nav/*`: `radials/selected-deg`, `nav-distance`, `signal-quality-norm`) | `pilot_radio_assistant.nas`, the radio gauge | the radio assistant's timer fails on `nil` (`radials/selected-deg` is an OBS *input* in FG, the rest is navdata) |
| `Coord` arithmetic beyond what `geo.nas` does | `pilot_assistant` (`course_to`, `apply_course_distance`) | those are Nasal in `geo.nas` and work already |

## The order that works (measured on the G91)

The G91's pilot assistant is behind four doors, in this order:

The airport/runway database is **in** (`navdata.rs`, ADR 0007): the procedure
selects `[LOWI|08]`, starts the engine and reaches phase `10.2`; what it waits
for there is the JSBSim throttle/EGT chain, not Nasal.

```
menu → sim/G91/menu/command → menu.nas → gui.Dialog.new(G91-Pilot-Assistant.xml)
  → button "Set active/idle"  (nasal binding → `eval` on the control socket, C164)
    → sim/G91/nasal/modules/set-active-autopilot = 1
      → load_modules.nas (timer, 1 s) → modules.Module.load()
        → io.load_nasal → pilot_assistant.nas + pilot_impact_control.nas
                          + pilot_intercept.nas (+ the radio assistant)
          → std.Vector.new — std.nas and the `Nasal/std/*.nas` it includes
          → take-off: the autostart runs (starter phases 2→4, N1/N2 up, C167);
                      the rollout/rotation needs `/sim/airport/closest-airport-id`
                      + `airportinfo()` — the nav database
          → landing:  needs the same navdata bindings
```

All of it runs now: the module is compiled in when the button is pressed and the
assistant's own timer consumes `engage-pilot-assistant-trigger`
(`nasal_modules_tests::the_aircraft_module_loader_loads_and_calls_main`). Three
things were missing besides `io.load_nasal`, and each one was pinned by a test:

| missing | symptom | fix |
|---|---|---|
| `/sim/aircraft-dir` in the launcher's runtime | `nil ~ "/Nasal/autopilot"` → `load_modules()` stopped before its first load | `NasalRuntime::with_set_file` publishes it (FG does it **before** Nasal) |
| `io.is_directory` on an **absolute** path | `Module.setFilePath` answered 0, the module kept the default path and the file was not found | `resolve` accepts any existing path, not only files |
| `std` (and `io.include`'s scope) | `std.Vector.new` → `undefined symbol: std`, the file did not load | `std` vendored; `io.include` runs in the including scope, as FG does |

The landing automation additionally needs the nav database (its own ADR: a port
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

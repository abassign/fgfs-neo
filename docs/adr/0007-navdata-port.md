# ADR 0007 — The navigation database is a Rust port with a background loader

- Status: **accepted**, implemented in the same change
- Date: 2026-11-20
- Deciders: FGFS new/ (Rust renderer)
- Related: ADR 0004 (modular architecture), ADR 0005 (one tree, many clients),
  `docs/nasal-api.md` (the API inventory), `docs/backlog.md` (C169)

## Context

The aircraft's own automation selects its departure and landing runway from the
**navigation database**. FlightGear loads `$FG_ROOT/Airports/apt.dat(.gz)` into
`NavDataCache` and answers `airportinfo()`, `findAirportsWithinRange()`
(`src/Scripting/NasalPositioned.cxx`) and the property
`/sim/airport/closest-airport-id` (`src/Main/positioninit.cxx`,
`src/Environment/environment_mgr.cxx`) from it.

Without it the G91's pilot assistant could start its engine and then stood at
`pilot_ass_status_id = 10` — `Search airport` — forever (measured, C167/C169):
`getprop("/sim/airport/closest-airport-id")` was `nil`, so the phase 10.0 branch
was skipped and the procedure never rolled.

The project rules say every mechanism is a **port** with a declared contract and
a fake adapter for the tests, and that data FG has is read from FG's own files.

## Decision

1. **The database is read, not rewritten**: the same file FlightGear reads
   (`Airports/apt.dat.gz`, gzip detected by magic bytes so a plain `apt.dat`
   works too), with FG's rules — airport position = mean of its runway
   endpoints, airports without runways dropped, first definition of an
   identifier wins, elevation returned in metres and runway length/width in
   metres as the Nasal ghosts expose them.
2. **It lives in `fg-assets`** (`crates/fg-assets/src/navdata.rs`): the crate
   that already owns FG's data formats and the Nasal host. No new crate, no new
   layer: `fg-assets` does not know about wgpu or the renderer.
3. **Loading is a background thread inside the store** (`Store::start`), and a
   frame never waits for it: `apt.dat` is ~80 MB of text, 0.45 s on the
   maintainer's machine, but a 0.45 s stall in the first second would still be a
   visible hitch. The load **publishes when it is done**, and a load that fails
   (missing file, corrupt archive, zero airports) leaves the previous snapshot in
   use and reports the reason.
4. **Refresh**: the loader re-reads when the file's timestamp changes (a new
   AIRAC or a TerraSync update) and, at the latest, after **one week**
   (`REFRESH`), as asked by the maintainer. It polls hourly, so the cost while
   nothing changes is one `stat`.
5. **What was loaded is data in the tree** (ADR 0005: the tree is the bus). The
   host publishes it, one writer, once per change:
   - `/sim/airport/closest-airport-id` — FG's own property, which the aircraft
     reads;
   - `/sim/navdata/{last-load-date,last-load-unix,airports,runways,source,loading,error,closest-airport-distance-nm}`
     — **ours** (declared here, not in FG), because "what database am I flying
     with, and when was it loaded" must be answerable from the property tree.
6. **Which airport is nearest is decided where the aircraft position is**: the
   host computes it on the position the scripts see (`/position/*`), at most
   every 0.5 s of virtual time or when the aircraft moved more than 250 m, and it
   writes a property only when the value changes (a `set` is also an event, C160).

## Consequences

- The G91's take-off procedure now selects `LOWI` and runway `08` and drives the
  engine start (measured: status `10` → `10.1` → `10.2`, N1 40, N2 45). What
  stops it after that is the throttle/EGT chain inside JSBSim, not the database.
- `docs/nasal-api.md` no longer lists `airportinfo`/`findAirportsWithinRange` as
  missing; `findAirportsWithinRange` and `airportinfo` accept FG's argument
  forms (identifier, type name, position, none).
- The next batches are navaids (`Navaids/nav.dat.gz`), fixes and airways, and
  the nav-radio computation. They are **not** in this port: they need their own
  Nasal surface (`navinfo`, `navdb.*`, `findNavaidsWithinRange`) and no current
  path needs them yet.
- A new dependency, `flate2` (already in the lock file through `png`/`ureq`,
  pure-Rust backend), for the gzip the data comes in.

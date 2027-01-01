# Troubleshooting log (symptoms, causes, fixes)

Working notes for recurring symptoms in this port. **Before debugging, search
this file**; **after fixing a problem, add an entry** with the symptom, the
measured cause, the files touched, the verification and the traps. Keep entries
short and factual: a future agent should be able to jump straight to the right
file/property instead of re-running the whole investigation.

The cases below came from the G91 bring-up (Dec 2026 / Jan 2027); they are the
first entries, not a limit.

## Quick diagnostic tools

- Launcher view logs: `assets/cache/last-job.log` (last run, rotated by the
  launcher) and `~/.cache/fgfs-renderer/jsbsim/G91-R1B-p*/jsbsim.log` (JSBSim
  child). `grep -E "WARN|ERROR|overlay|canvas|FDM:"` first.
- Live property tree: the viewer's control socket
  `printf 'get /path\ngetm /a /b\ntree /prefix\n' | socat - TCP:127.0.0.1:<api-port>`.
  `get` answers from the viewer tree; `/fdm/jsbsim/**` and root paths are
  **separate nodes** unless an alias was set (see entry 6).
- Aircraft data variants: the flight model used by FlightGear in the logs is
  often a different folder (`fgfs.log`: `aircraft-dir = …`). Diff the aircraft
  folder against `~/fgfs-airplane/G91-R1B_HD-backup` **before** trusting the
  model: a previous raw edit to aircraft data can explain a handling change.
- Model/animation checks: `--dump-anim <object>` prints the evaluated matrices;
  `--dump-meshes` lists mesh names/materials/textures; `RUST_LOG=debug` shows
  which overlay rules matched (`overlay: … (N correzioni)`).
- Never edit `~/fgfs-airplane/**` to work around a renderer/physics problem:
  use `assets/overlay/patches.txt` (scripts) or a documented cache/compat
  mechanism, and record the removal condition in `docs/compat-ledger.md`.
- Caches can hide regressions: `./scripts/reset-cache.sh --all` (moves caches),
  especially `*-unrunnable.txt` and the JSBSim rate-class split.

## 1. SFOM-83A collimator reticle vanished / barely visible

- **Symptom:** the cross on `Collimator_glass_TargetDOWN` disappears or is
  almost invisible in daylight; canvas/timer seem alive.
- **Cause:** the reticle is a Canvas image composed from
  `SFOM_83A_01.nas`; its glass material uses
  `sim/G91/gauge/SFOM_83A/alpha`. In the lamp-on branch the script computes
  `whiteLight_sun = lightIntesity - ambient*0.9`; with battery-only power in
  daylight it goes negative and `<transparency>` clips it to 0. Even floored at
  0.25 it was faint against sun/sky glare; the same opacity at night with the
  engine running is ~0.5567.
- **Fix:** `assets/overlay/patches.txt` rule on `SFOM_83A_01.nas` (do not edit
  the aircraft file): floor `whiteLight_sun` at **0.55** while the lamp is on.
  Canvas live update lives in `fgviewer/src/canvas_live.rs` /
  `fg-assets/src/canvas.rs`; source texture path is in the script.
- **Verify:** `get /sim/G91/gauge/SFOM_83A/alpha` (0.55 lamp on daytime, ~0.27
  lamp off), `get /sim/G91/gauge/SFOM_83A/collimator_green`; log
  `overlay: … (3 correzioni ai dati dell'aereo)` and
  `canvas: Collimator_glass_TargetDOWN aggiornata`.
- **Trap:** the bright green line/red dot on the canopy are lamps, not the
  reticle; `Kollsman_ME4` is the *old* ASI (commented out in `Cockpit.xml`).

## 2. Aircraft sinks into a rising runway during take-off

- **Symptom:** on a sloped runway the model keeps the threshold altitude while
  the drawn surface climbs; wheels sink.
- **Cause:** a stand-alone JSBSim uses `FGDefaultGroundCallback`, a sphere with
  one constant `mTerrainElevation` (`FGGroundCallback.cpp`); FlightGear updates
  the ground under the aircraft from its ground cache
  (`FGInterface::_update_ground_elev_at_pos`). The initial `<elevation>` in
  `init.xml` is only one height.
- **Fix:** `fgviewer/src/ground_follow.rs` samples `Ground::geod_height` under
  the live aircraft and sends the change to JSBSim as
  `position/terrain-elevation-asl-ft` (feet, `fg-sim/src/jsbsim/compat/ground.rs`,
  dead band 0.05 ft). No command channel with a FlightGear mirror.
- **Verify:** log `FDM: ground elevation under the aircraft …`; JSBSim
  `position/terrain-elevation-asl-ft` and `position/h-sl-ft` follow the runway
  elevation.
- **Declared limit:** JSBSim's default ground normal stays radial; only the
  elevation follows, not the slope pitch. Also remember the ground start is now
  parked on real wheels (entry 3).

## 3. G91 maneuverability "extremely limited" compared with FlightGear

- **Symptom:** slow/weak pitch response, G91 barely rotates or pulls; full aft
  stick tops out around ~6–7° alpha at 250 kt.
- **Cause:** the aircraft folder used by our viewer had a raw edit from C99 in
  `Systems/G91-mass-balance.xml` (CG 209 → 198 in; total CG 201.4 vs 209.2 in,
  ~14% MAC more static margin). FlightGear had been flying
  `G91-R1B_HD-backup` (original CG 209, confirmed by `fgfs.log`). The edit was
  itself a workaround for the aircraft tipping onto its tail skid at CG 209
  because startup placed the CG ~0.2 m above the real FDM gear (visual bounds
  5.41 ft vs real gear 4.85 ft below CG), so it bounced on the nose gear.
- **Fix:** restore the aircraft's own file from `G91-R1B_HD-backup` (no raw
  model edits). Ground start is handled in `fg-sim/src/jsbsim/process.rs`:
  JSBSim starts with `--suspend`; after `RunIC()` (systems already positioned
  `gear/unit[i]/z-position`) it reads `inertia/cg-z-in` and the gear z values,
  sets `position/h-agl-ft` to `min((cg_z - gear_z)/12) - 0.05 ft`, then clears
  `simulation/pause`.
- **Verify:** G91 at LOWI 08 settles in ~1.5 s at ~2.90° pitch with all three
  gear WOW 1, tail skid 0, AGL ~4.76 ft; full aft stick restores ~11° alpha at
  250 kt; log `FDM: partenza a terra su ruote: CG a … ft AGL`.
- **Trap:** do not change CG to fix a ground attitude; fix the initial state.

## 4. Keyboard `P` (pause) and `G` (gear) do nothing

- **Symptom:** no pause and no gear toggle from the keyboard.
- **Cause:** the viewer's window only mapped `Q`, `V`, `Esc`, `F3`, zoom and
  pan; no flight-command keys existed.
- **Fix:** `fgviewer/src/key_commands.rs`:
  - `P` toggles `/sim/freeze/master` and sends `simulation/pause` to JSBSim;
    `window.rs` skips `poll_fg`/`pump_nasal` while paused and shifts
    `session_start` on resume so the viewer/Nasal clock does not jump.
  - `G` toggles `/controls/gear/gear-down` and sends `gear/gear-cmd-norm` plus
    absolute `/controls/gear/gear-down` (the X52 `gear-toggle` path).
- **Verify:** JSBSim `gear/gear/position-norm` moves from 1 to 0 after a gear
  command; `get /controls/gear/gear-down` flips; `P`/`G` need the 3D window
  focused (Wayland). If a new key fails, check `keymap::letter_key` (CTRL
  letters arrive as control codes) and arm order in `window_event`.

## 5. Airspeed indicator (all-JSBSim gauge) does not move

- **Symptom:** the Kollsman ASI needle stays at zero while other instruments
  work.
- **Cause:** the visible gauge is **Kollsman AVU-8-B** (`Cockpit.xml` loads
  `Kollsman AVU-8-B/Kollsman AVU-8-B.xml`; `Kollsman_ME4` is commented out).
  Its needle reads
  `fdm/jsbsim/systems/gauges/pneumatic/AVU-8-B/CAS-to-gauge-deg`, computed by
  the JSBSim system `Systems/AVU-8-B.xml` from
  `/instrumentation/airspeed-indicator/indicated-speed-kt` and
  `indicated-mach`. Those FG-side instrument nodes were only seed 0 in the
  JSBSim child: `instruments.rs` writes in the viewer tree, the child has its
  own tree.
- **Fix:** `fgviewer/src/instrument_feed.rs` forwards changed model-read
  instrument outputs to JSBSim via `Command::Script`. The set is
  `Declarations::roots` minus `Declarations::written` (new
  `fg_sim::jsbsim::written_paths()` scans `<output>/path</output>` in systems so
  e.g. `altimeter/setting-inhg` written by the G91 altimeter knob is not fed
  back). `instruments.rs` also publishes `indicated-mach` (from
  `/fdm/jsbsim/velocities/mach` or `/velocities/mach`);
  `fdm_paths.rs` streams `velocities/mach`.
- **Verify:** live G91 ground: `CAS-to-gauge-deg` tracks `indicated-speed-kt`
  (e.g. 0.0036 vs 0.0039, not 0); in flight both move. If a JSBSim gauge is dead,
  first read its XML `<property>` and check the system that writes it; do not
  assume `Kollsman_ME4` is the active instrument.

## 6. `/position/altitude-ft` reads 0 every frame

- **Symptom:** the API/animations see `/position/altitude-ft = 0` although the
  FDM state packet carries ~1917 ft; instruments computed before the overwrite
  still looked right.
- **Cause:** the G91 `-set.xml`/common data has a multiplay alias node
  `<float n="3" alias="/position/altitude-ft"> 0 </float>`. `Tree::flatten`
  emitted the alias node's own stale text, and `nasal_host::sync_from_tree`
  wrote it back; `Tree::set` follows aliases to the target, so every frame
  overwrote `/position/altitude-ft` with 0.
- **Fix:** `fg-props/src/lib.rs::flatten` and
  `fg-assets/src/nasal_host.rs::sync_from_tree` skip nodes with
  `alias.is_some()` (alias = reference, never a value). Test in
  `fg-props/src/props_tests.rs` (`aliases_forward_get_and_set`).
- **Verify:** `get /position/altitude-ft` now matches the state packet (~1917
  at LOWI) instead of 0; alias reads still resolve to the target.

## Entry template

```markdown
## N. Short symptom title

- **Symptom:** …
- **Cause:** measured/observed cause, including the data/property/file.
- **Fix:** files and mechanisms touched; no aircraft edits unless guarded.
- **Verify:** command/log/test/screenshot that proves it; declared limits.
```

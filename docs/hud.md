# The HUD: FlightGear's 2D overlay, and what of it runs here

FlightGear's HUD is not a per-aircraft feature of the renderer: it is a **2D
overlay described by data** in `$FG_ROOT/Huds/*.xml`, switched by two properties
and drawn once per frame after the scene. This is the first slice of that
mechanism: the `<label>` items, on screen, with FG's own files.

Why it exists: in the cockpit the pilot reads speed on the ASI and altitude on
the altimeter — and on the G91 the panel's altimeter is **static in the aircraft's
own data** (see §4). The HUD is FG's own way to have numbers in front of the eyes
without touching the model, and it works outside the cockpit too.

## 1. How to turn it on

```bash
# the launcher: "Camera e output" → HUD di FlightGear + the file to use
./launcher.sh

# FG's own option (src/Main/options.cxx: --enable-hud)
fgviewer … --enable-hud

# which file: /sim/hud/path, relative to $FG_ROOT (FG's default is default.xml)
fgviewer … --enable-hud --prop /sim/hud/path=Huds/developer.xml

# live, from the launcher's control socket
printf 'set /sim/hud/visibility[1] 1\n' | socat - TCP:127.0.0.1:8056
```

Properties, exactly FG's:

| property | meaning |
|---|---|
| `/sim/hud/visibility[1]` | on/off (`--enable-hud` sets it; a `--prop` wins over it) |
| `/sim/hud/path` | which HUD file, resolved under `$FG_ROOT` unless absolute (`Huds/default.xml`) |
| `/sim/hud/color/{r,g,b,a}` | ink colour (FG's green: 0, 1, 0, 1) |

Useful files in the fgdata installed here:

| file | what it shows |
|---|---|
| `Huds/developer.xml` | **Airspeed / Altitude / Elevation / Heading** plus VSI, AoA, aero coefficients, control positions — the take-off readout |
| `Huds/minimal.xml` | airspeed, altitude, heading, FOV, frame rate |
| `Huds/f16.xml`, `Huds/NTPS.xml` | tapes and ladder (declared unsupported, §3) |
| `Huds/default.xml` | imports the sets: coordinates, compass, controls, parameters, autopilot, gps, ladder |

`developer.xml` is the one to use during a take-off: its labels are in the
640x480 plane, so they do not cover the flight instruments in the cockpit view.

## 2. What is implemented

- the **overlay plane**: 640x480, origin at the centre, `y` **up** — FG's own
  convention (`$FG_ROOT/Docs/README.hud`, "About Instrument Placement"). The plane
  is scaled by `min(width/640, height/480)` and centred, so the same HUD looks the
  same at any window size and is never stretched;
- `<import>` with `<x-offset>`/`<y-offset>`, up to 8 levels (the data nests two);
- `<label>`: `<name>`, `<x>`, `<y>`, `<halign>` (left/center/right, default
  center), `<format>`;
- **the input channel** of an item (`$FG_ROOT/Docs/README.hud` §2.1.2):
  `<property>`, `<factor>`, `<offset>`, `<min>`, `<max>` and `<damp>` (FG's
  `EWMA_lowpass`, `coeff = 1 - 1/10^damp`, stepped once per frame — the average
  starts at zero, as in FG, so a damped tape ramps up over the first frames);
- **`<tape>` and `<gauge>`**, FG's "instrument scale" (`§2.2.2`/`§2.2.4`): the
  box `<x>/<y>/<width>/<height>`, `display-span` as the value range across it,
  `<major-divisions>`/`<minor-divisions>` as value steps (major ticks longer,
  and the numbers there), `<option>` `vertical`/`horizontal`, `left`/`right`/
  `top`/`bottom`/`both` for the numbers, `notext`, `noticks`, `pointer-type`
  `fixed`/`moving` + `marker-offset` + `enable-pointer`, and the `tick-*`/`cap-*`
  edges;
- **`<ladder>`**, the pitch ladder (`§2.2.6`): rungs every `<divisions>` degrees,
  `<compression-factor>` px per degree, rotated with the bank angle about the
  centre of its box, `<screen-hole>` splitting each rung, `<display-span>` as
  the pitch range, plus `<enable-fuselage-ref-line>`, `<enable-target-spot>`,
  `<enable-zenith>`/`<enable-nadir>`. The remaining `enable-*` of the file
  (`velocity-vector`, `drift-marker`, `alpha-bracket`, `energy-marker`,
  `climb-dive-marker`, `glide-slope-marker`, `energy-worm`, `waypoint-marker`,
  `hat`) need data this port does not compute and are listed in the log;
- `<condition>` on an item (label, tape, gauge, ladder), with SimGear's semantics for the
  subset the HUD data uses (`property`, `equals`, `greater-than`, `greater-than-equals`, `less-than`,
  `and`, `or`, `not`); **a missing property is false**, never an error;
- `<format>` as a `sprintf` subset — `%%`, `[0-][+ ][width][.prec]` and
  `d i u f F e E g G s` — because the format strings are FG's;
- the drawing is a separate pass over the tone-mapped frame (`load`, alpha
  blending, no depth), with one 8x10 ASCII bitmap font (`crates/fg-render/src/hud/font.rs`,
  no font-engine dependency).

Measured on the G91 at LOWI, `--view 0 --enable-hud`:

| HUD file | items | quads | pass |
|---|---|---|---|
| `Huds/developer.xml` | 57 (46 labels + 11 tapes/gauges) | 486 | 0.6 ms |
| `Huds/f16.xml` | 9 labels + 2 tapes | 31 | 0.6 ms |
| `Huds/default.xml` (all sets: labels + KIAS/AMSL/VS tapes + 7 gauges + the pitch ladder) | 41 | 190 | 0.6-12 ms (the first frames build the pipeline once) |

On the image: `Airspeed 112 Kts`, `Altitude 3300 ft`, `Heading 80.0 Deg`
(developer) and, with `default.xml`, the KIAS tape reading 120…160 kt with the
pointer on 140, the VS tape -100…100 and the AMSL tape 3200…3400 ft on 3300; with
`pitch=8`, `roll=20` the ladder's rungs (0° and +10°) sit tilted by the bank
angle with their angles at the inner ends of the `screen-hole`.

The HUD is **not** in the scene budget of `docs/renderer-2026.md`: the offscreen
bench draws it once, on the frame it saves, and times it on its own log line.

## 3. What is not implemented (declared, never silent)

`HudDef::load` counts what it reads and does not draw, and logs it once:

```
HUD: …/Huds/default.xml — 40 items; not drawn (declared):
     ladder x1, runway x1, turn-bank-indicator x1
```

- **`<dial>`, `<turn-bank-indicator>`, `<runway>`, `<aiming-reticle>`** — FG's
  round dials, the turn/bank indicator and the runway symbol; nothing of them is
  drawn;
- **`<enable3d>`** — a HUD fixed to the aircraft instead of the screen;
- **`<blinking>`, `<box>`, `<pointer-*>` of a label** — presentation options of a
  label; `<prefix>`/`<postfix>`/`<digit>` are not read either;
- inside a tape/gauge: `tick-type circle`, `tick-length constant|variable`,
  `zoom`, `modulo`, `autoticks` are accepted and ignored;
- text is a monospace 8x10 cell, not FG's OSG font: the same cell count, a
  different letterform. `<width>`/`<height>` of a label are ignored (they are the
  box of the item, and the item is a line of text).

**Two ambiguities of the data, declared rather than guessed.** Both need FG's
`src/HUD/xmlhud.cxx`, which is **not** in the FlightGear tree this project reads
from — only `README.hud` describes the format:

1. the `tick-*`/`cap-*` flags are read as "this edge of the box": each flag
   draws tick marks (or a border line) along its own edge;
2. `<major-divisions>`/`<minor-divisions>` are read as **value steps**. That is
   right for every `<tape>` in the data (KIAS: 10 kt majors, 5 kt minors over
   50 kt), but the `<gauge>` items of `Huds/Sets/controls.xml` declare
   `major-divisions 50` with an input range of 2 units and no `display-span`:
   under this reading no tick lands inside the range, so such a gauge shows its
   pointer only. Changing the rule for those items would be a guess.

## 4. Why the cockpit alone is not enough: the G91's altimeter

Measured while adding the HUD, worth writing down: in `G91-R1B_HD` the panel
altimeter (`Models/Parts/Cockpit/Gauges/Altimeter/Altimeter.xml`) animates the
objects `needle100`, `needle1000`, `needle10000` — **which do not exist** in
`altimeter.ac` (its meshes are `hand01a`, `hand02a`, `hand03a`, used only by the
`material`/`noshadow` animations). `--dump-anim needle` finds no mesh, and setting
`/instrumentation/altimeter/indicated-altitude-ft` from 1918 to 12000 ft changes
**0 pixels**. The same data is in FlightGear, so the same needle would be static
there: it is the aircraft's bug, and the model is not ours to edit.

The **airspeed** indicator does move: `Kollsman AVU-8-B` is placed unconditionally
in `Cockpit.xml` and its needle (`arrow center A`) rotates with
`/fdm/jsbsim/systems/gauges/pneumatic/AVU-8-B/CAS-to-gauge-deg`, computed by the
aircraft's own `<system>` from `/instrumentation/airspeed-indicator/indicated-speed-kt`
(which `fgviewer/src/instruments.rs` publishes from `/velocities/vc-kts` and which
travels to the FDM because it is one of the model's referenced paths). It needs
`--jsbsim`: without the FDM that value stays 0.

The old `Kollsman_ME4` gauge, which read `indicated-speed-kt` and
`pressure-alt-ft` directly, is **commented out** in the aircraft's `Cockpit.xml`
("Old anemometer version").

## 5. Where the code is

| file | what |
|---|---|
| `crates/fg-render/src/hud.rs` | overlay plane, draw list, atlas, pipeline per target format, `impl Renderer` for the draw entry points |
| `crates/fg-render/src/hud/font.rs` | the generated 8x10 ASCII bitmap (header says how) |
| `shaders/hud.wgsl` | vertex passthrough, atlas coverage, alpha blend |
| `crates/fgviewer/src/hud.rs` | `HudDef` (the loader, `<import>`, the item list), `Runtime` (path/visibility, the filter memory) |
| `crates/fgviewer/src/hud/label.rs` | `<label>` |
| `crates/fgviewer/src/hud/scale.rs` | `<tape>` and `<gauge>` |
| `crates/fgviewer/src/hud/ladder.rs` | `<ladder>`, the pitch ladder |
| `crates/fgviewer/src/hud/input.rs` | the input channel: factor/offset/min/max/damp |
| `crates/fgviewer/src/hud/format.rs` | FG's `sprintf` subset |
| `crates/fgviewer/src/hud/cond.rs` | the `<condition>` subset |

Tests: `text_is_laid_out_in_the_overlay_plane`, `the_plane_is_scaled_and_centred`,
`every_ascii_glyph_has_its_rows`, `the_format_is_printed_like_printf`,
`an_import_places_its_labels_with_the_offsets`,
`a_condition_hides_the_item_and_a_missing_property_is_false`,
`the_developer_hud_shows_speed_and_altitude` (skips when fgdata is absent),
`a_missing_property_is_false`, `and_or_not_combine_like_simgear`,
`a_vertical_tape_puts_the_value_at_the_centre`,
`ticks_and_numbers_follow_the_display_span`,
`a_fixed_pointer_stays_centred_while_the_numbers_move`,
`notext_and_noticks_are_honoured`, `the_channel_applies_factor_offset_and_clamp`,
`damp_one_keeps_nine_tenths`, `a_string_property_is_passed_through`,
`a_label_places_its_text_and_its_value`, `a_rung_sits_where_pitch_and_compression_say`,
`roll_rotates_the_rung_about_the_box_centre`, `the_screen_hole_splits_the_rung`,
`rungs_outside_the_box_are_not_drawn`, `the_undrawn_options_are_named`.

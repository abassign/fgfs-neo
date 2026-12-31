# Airport lights: 3D fixtures from FlightGear's airport data (C232)

All airport lights are **3D objects**, not 2D sprites/point lights: every lamp
is a physical fixture (base flange, pole, lamp head + visor, inset ring,
threshold housing, PAPI box, VASI bar) plus an emissive 3D glow sphere. The
halo comes from the HDR bloom chain (`fg-render/src/bloom.rs`), the same
mechanism as the aircraft lamps. No point sprite is used anywhere: `shaders/
scene.wgsl` draws ordinary indexed triangles.

**High-resolution visibility (LOD):** a 0.6 m sphere would be sub-pixel at a
few kilometres on a 1440p/4K monitor. Each glow shell is therefore its own 3D
mesh and `poses_with_lod` scales it around its own centre so its apparent
diameter never falls below 2.4 px (computed from the viewport height and
vertical FOV, `fgviewer::airport_lights::min_light_angle`), capped at 96x.
Near the lamp the scale is 1 (true size); far away the 3D sphere grows
instead of becoming an invisible dot. The structure meshes stay unscaled.

## Data (already in FG, no external download)

| source | what it gives | use |
|---|---|---|
| `$FG_ROOT/Airports/apt.dat.gz` (v1000, Robin Peel, GPL) | row 100: runway geometry, width in metres, displaced threshold, `center_lights`, `edge_lights`, markings, approach lighting code, `tdz`, `reil` per runway end | runway, threshold, centerline, TDZ, REIL fixtures |
| same file, row 21 | PAPI/VASI position, heading, glide angle, runway id, type (`PAPI-4L/R`, `VASI`, `WIG-WAG`), numeric code | 4-box PAPI arrays |
| `$FG_ROOT/Airports/apt.dat.ws3.gz` (v1200) | same runways plus pavements/line features and `lightCode` fields | next: taxiway/helipad lights (not parsed yet) |
| TerraSync `<ICAO>.threshold.xml`, `.ils.xml`, `.groundnet.xml` | displaced thresholds, ILS, taxi routing/parking | cross-check and next taxiway work |

The X-Plane Scenery Gateway (`gateway.x-plane.com`) has newer layouts but its
content licence is Laminar's, not clearly compatible with this repository's
GPL-2.0-or-later: use it only as a reference, not vendored. FlightGear's C++
`apt_loader.cxx` ignores row 21; the data ships in the same file, so we parse
it (`fg-navdata/src/apt.rs`).

Note: apt.dat v850 row 100 width is **metres**, not feet (FlightGear's
`FGRunwayBase::widthM()` returns the field unchanged); `fg-navdata` was
converting it by 0.3048 and now matches FG.

## Layout rules (ICAO Annex 14 / FAA)

- **Edge lights** (if `edge_lights > 0`): both sides, spacing ≤ 60 m (30 m
  when the runway is shorter than 1200 m), white except the last
  `min(600 m, L/3)` of each end, which is yellow.
- **Threshold / runway-end bars** (if `edge_lights > 0`): across the runway
  width, green toward the approach and red toward the runway. With no
  displacement they share one 3D housing; with a displaced threshold they are
  **two separate bars**: red runway-end lights at the physical end and green
  threshold lights at the displaced threshold (LOWI 08 has 103 m displacement:
  +17 fixtures).
- **Centerline** (if `center_lights > 0`): every 15 m, white, alternating
  red/white from 900 m to 300 m before each end and red inside the last
  300 m.
- **TDZ** (per end, if `tdz_lights > 0`): pairs of 3-lamp barrettes at 150,
  300, … 900 m from the threshold while inside half the runway, inner lamp
  edge 9 m from the centerline (ICAO touchdown-zone marking spacing), lamps
  1.5 m apart across the runway.
- **REIL** (per end, if `reil > 0`): two flashers 6 m outside the edge and
  10 m before/after the threshold (1 Hz flash, half period on, one additive
  mesh per pair).
- **PAPI** (row 21 code 2/3: PAPI-4 left/right; 4: 2-box PAPI-S; 1/5: VASI):
  four boxes 9 m apart laterally, transition angles `glide + (i-1.5) × 20'`
  (ICAO Annex 14, 5.3.5: glide −30', −10', +10', +30'). Each box is white
  above its transition angle and red below, evaluated from the **actual
  viewing angle** in the vertical plane through the approach direction:
  4 red well below, 1 white/3 red below, 2 white/2 red on the glide path,
  3 white/1 red above, 4 white well above. The scene eye (UFO, cockpit,
  orbit camera) is used, so the colours follow the viewpoint, not only the
  aircraft; the geodetic position is the fallback. Horizontal coverage comes
  from the angle table (PAPI default azimuth ±10°, floor 0.05); the ~3'
  red/white transition sector is rendered as the binary boundary.
- **Approach lighting** (row 100 approach code per end, values 0..12 from the
  X-Plane apt.dat 1000 spec): ODALS (1), MALSR (2), SSALR (3), ALSF-1 (4),
  ALSF-2 (5), Calvert (6), Calvert Cat II/III (7), SSALF (8), SALS (9),
  SALSF (10), MALS (11), SSALS (12). ODALS is five lamps 91 m apart from
  305 m; the 1400 ft systems (SSAL*/SALS*/SSALS) are 420 m with one 300 m
  crossbar; MALSR/MALS and ALSF-1/2 are 730 m (ALSF 5 crossbars from 150 m);
  Calvert 900 m. White centerline lamps every 30 m, 5-lamp crossbars, red
  side rows for ALSF-2 / Cat II/III in the first 300 m. Systems with
  sequenced flashers get five lamps flashing in sequence (120 ms each, 60 ms
  apart, outer → threshold, 1 Hz).
- **Helipads** (row 102 `edge_lights > 0`): green inset lamps around the pad
  perimeter, 3 m spacing.
- **VASI / 2-box PAPI** (row 21 codes 1/5 and 4): VASI uses 2 or 3 bars of
  three lamp boxes (12 m apart along the runway, 5 m across), PAPI-S 2 boxes
  9 m apart; each bar/box turns white above its transition angle, red below.
- **Wig-wags** (row 21 code 6, runway guard lights): two amber lamps 2.4 m
  apart, flashing alternately at 1 Hz; placed once per row (not tied to a
  runway record). Row 21 rows without a runway id are matched by heading and
  proximity (< 600 m from a threshold) in the newer apt.dat files.
- Heights are sampled on the runway **centreline** (the DEM edge can be 2–3 m
  off) and applied to the lateral offset, so fixtures follow the longitudinal
  slope like `$FG_ROOT/Nasal/runway-lights.nas` does.

## Architecture (ADR 0004)

- `fg-navdata/src/lib.rs`, `apt.rs`: `Runway` light flags, `Papi` rows,
  `Airport::papis`; tested in `fg-navdata/src/tests.rs`.
- `fg-assets/src/airport_lights.rs` (+ `builder.rs`, `geom.rs`, `runway.rs`,
  `approach.rs`, `tests.rs`): pure generator `build(airports, origin, ground)` →
  `AirportLights`:
  - opaque `airport_lights_structure` mesh (poles, bases, housings, no
    shadows);
  - one additive glow-sphere mesh per lamp (3D low-poly sphere, black diffuse
    so it is invisible by day), one mesh per PAPI box and per grouped dynamic
    pair/bar;
  - `poses(gate, viewer, time)` → per-mesh emission for day/night, PAPI/VASI
    red/white, REIL/wig-wag/approach flashers; `poses_with_lod(..., eye,
    min_angle)` adds the per-lamp 3D LOD scale.
- `fg-render/src/lib.rs`: static scenery now honours `material.emissive` as
  the base object pose (the lenses/housings were ignoring it);
  `update_mesh_state` drives the per-frame poses.
- `fgviewer/src/airport_lights.rs`, `window.rs`, `main.rs`: builds the lights
  for airports within 10 nm of the start/reference point, uploads them as a
  separate draw group in the same shift frame, updates poses every frame
  (window) or once (offscreen). Day/night uses the shader's
  `smoothstep(-0.25, 0.05, sun_el)` formula; below 5 km visibility the lights
  come on by day too (`GroundLightManager`). The switches
  `/sim/rendering/airport-lights/enabled` (default on) and
  `/sim/rendering/airport-lights/brightness` (default 1) live in the tree.
  In the window the set is rebuilt when the aircraft moves more than 4 nm from
  the centre it was built around, so flying to another airport lights it.

## Replaceable 3D fixture models (C240)

The fixture geometry can come from real AC3D models in
**`assets/airport-lights/`** (override with `FG_AIRPORT_LIGHTS_DIR`; the loader
also checks the working directory and the executable's ancestors). File names
replace one fixture family each: `edge.ac`, `edge-grass.ac`, `centerline.ac`,
`threshold.ac`, `papi.ac`, `vasi.ac`, `approach.ac`, `flasher.ac`, `reil.ac`,
`wigwag.ac`, `helipad.ac`; a missing file falls back to the procedural 3D
fixture. Restarting the viewer picks up a replaced file, no rebuild needed.

Conventions: AC3D in FG `makeZUpFrame` axes (local X south, Y east, Z up) in
metres, origin at the base; the generator merges the model into the dark
structure mesh and places its own emissive 3D glow sphere at the model top
(`top_m`), where colour/LOD/angle/distance response apply. See
`assets/airport-lights/README.md`.

Shipped now:
- `edge.ac` — **LEMIR14 "cup 14"** copied unmodified from G91-R1B_HD
  (3312 verts, 1104 triangles, 0.41 m tall), used for the runway edge lights;
- `edge-grass.ac` — **LEMIR-Cone** from G91-R1B_HD (4200 verts, 1400
  triangles, 0.66 m tall); loaded and ready, surface-code selection not wired
  yet.

Measured LOWI night 1000×700 with the real edge model: 279 3D objects, 295
mesh, **100 260 triangles**, 1.11% bright pixels, 60.2 fps / 16.7 ms in the
window (geometry 2.26 ms). No external web models were fetched: online model
sites have uncertain licence/scale/axis; FlightGear's own
`Models/Accessories/RunwayLights` (the G91 LEMIR models) is the vetted source.

## Per-light 3D model loading and usage types (C241)

The [Airport] tab has a **Modelli 3D delle singole luci** table: one row per
light family (`edge`, `centerline`, `threshold`, `papi`, `vasi`, `approach`,
`flasher`, `reil`, `wigwag`, `helipad`), a file name (`.ac`), a usage-type
selector and a **Carica file** input. Usage types:

| key | meaning |
|---|---|
| `erba` | airport in grass (runway surface code turf/dirt/gravel/lakebed) |
| `cemento` | airport in concrete/asphalt (paved runway) |
| `alto` | elevated fixture type (edge, threshold, PAPI, approach, REIL, …) |
| `piano` | flat/inset fixture type (centerline, TDZ, helipad) |
| `nessuno` | no model: procedural 3D fixture |

Uploaded `.ac` files are written to
`~/.config/fgfs-renderer/airport-lights/` via `POST /api/airport/model`
(basename sanitised, `.ac` only, ≤ 8 MB) and referenced by the assignment
table; existing files in `assets/airport-lights/` (or `FG_AIRPORT_LIGHTS_DIR`)
can be typed by name. Assignments live in `airport-lights.json` (schema v4,
`models` array; v1→v2→v3→v4 migration) and are published live as
`/sim/rendering/airport-lights/models/count` and `.../{i}/{light,file,use-type}`.
`LightModels::load_from_tree` resolves the files across the user folder and
the installation folders; `models_signature` in the viewer triggers a live
rebuild of the airport set when the table changes (no restart needed).
Selection (`LightModels::select`): grass + elevated → `erba`, `alto`,
`cemento`; paved + elevated → `cemento`, `alto`, `erba`; flat →
`piano`, `cemento`; `nessuno` never selected.

Defaults: `edge` with `edge.ac` (`cemento`, LEMIR14), `edge` with
`edge-grass.ac` (`erba`, LEMIR-Cone), the other families `nessuno`
(procedural). Measured LOWI night with the real edge model: 100 260 triangles,
60.2 fps / 16.7 ms. Verified live assignment with properties
(`models/count=1, light=edge, file=edge.ac, use-type=cemento`) loads the
model and keeps 100 260 triangles.

## [Airport] tab and `airport-lights.json` (C236)

The launcher's **[Airport]** tab edits the user's permanent settings in
`~/.config/fgfs-renderer/airport-lights.json` (`$XDG_CONFIG_HOME` respected):

- **enabled** switch and **brightness**;
- **always_on** switch ("Luci sempre accese (giorno e notte)", default **on**):
  the tower/PCL state of a busy airport — runway, PAPI and approach lights stay
  on by day too. With the switch off they turn on only at night or below 5 km
  visibility (FG `GroundLightManager` rule). Live property:
  `/sim/rendering/airport-lights/always-on`;
- note: the radio/PCL activation on a real tower frequency is not simulated;
  the switch/property is that tower state;
- **distance reduction** slider: coefficient `k` per km, applied as
  `1 / (1 + (k · km)²)` to every lamp's emission (default 0.45);
- **5-state beam intensity** button with an editable table of the five
  multipliers (`intensity_steps`, default `[0.4, 0.65, 1.0, 1.4, 1.9]`,
  selected state default 3rd = 1.0);
  schema version 3 (`v1` beam defaults and `v2` files without `always_on` are
  migrated on load, custom rows/values preserved);
- **angle table** (ICAO/FAA intensity distribution, editable per light class):
  `beam_deg` (elevation half-angle of the main beam), `azimuth_deg` (horizontal
  coverage; 180 = omnidirectional, PAPI/VASI default 10° toward the approach)
  and `floor` (local luminosity at high angles, so runway lights stay faintly
  visible from above). The main beam is full up to `beam_deg`, then fades to
  `floor` over another **half** `beam_deg` span (a crisp regulatory edge).
  Defaults (schema version 2): runway 10°/180°/0.12, approach 8°/180°/0.08,
  papi 10°/10°/0.05, reil 10°/180°/0.06, wigwag 10°/180°/0.06, helipad
  18°/180°/0.12. Version-1 files whose rows still equal the old defaults
  (18°/12°/…/0.18) are migrated automatically, keeping custom rows and the
  distance/intensity choices.

Every change is written immediately to the JSON (temp + rename) and pushed to
the live viewer as `/sim/rendering/airport-lights/*` properties (`enabled`,
`brightness`, `intensity`, `distance-reduction`,
`angles/<class>/{beam-deg,azimuth-deg,floor}`). `/api/run` passes the same
values as `--prop` so a new viewer starts with them; a missing/invalid file
falls back to the defaults and is created on the first change.
`GET/POST /api/airport` expose the settings to the page.

The angular response is applied in `AirportLights::poses_with_settings`: the
elevation angle between the local vertical at the lamp and the eye attenuates
from full intensity inside `beam_deg` to `floor` one beam-span above it; for
directional classes the horizontal angle from `aim` (toward the approach)
attenuates outside `azimuth_deg`; the distance factor multiplies the same
emission. Because the LOD sphere still guarantees 2.4 px, far lights remain
visible but dimmer (measured LOWI night: bright pixels 4.04% -> 2.24%).

## Verification

- `cargo test -p fg-assets --lib airport_lights`: layout counts on a synthetic
  1000 m runway, no duplicate reciprocal runway, PAPI red/white at the glide
  path, day-off/REIL flash.
- `./scripts/airport-lights-check.sh`: LOWI at night, assert the log reports
  `279 oggetti 3D … 295 mesh … 100260 triangoli` (LOWI 08 displaced threshold
  adds 17 bar lamps, LOWI 26 has the ODALS) and the frame has the lit runway
  (measured 1.11 % bright pixels with the C236/C237 distance/angle defaults,
  down from 4.04 % before them; window still 60.2 fps / 16.7 ms). The world upload stays 4882 mesh / 669 ms; the airport lights
  group is 295 mesh / 27 600 triangles.
- `airport_lights::tests::distant_glow_shells_are_scaled_up_as_3d_geometry`
  checks the LOD (identity at 6 m, >5x at 8 km, centred on the lamp).
- `airport_lights::tests::replaceable_models_folder_loads_the_g91_edge_lamp_and_falls_back`
  checks LEMIR14 loads from `assets/airport-lights`, its bounds/triangles and
  the procedural fallback when the folder is missing.
- Launcher tests cover the schema v4 `models` migration, clamping/sanitising
  of the assignment rows and the 57 properties; `/api/airport/model` and
  `/api/airport` verified against a temporary `XDG_CONFIG_HOME` (upload
  saved, JSON updated with 12 rows).
- `airport_lights::tests::papi_follows_the_icao_four_colour_states_from_the_view_angle`
  checks the five ICAO PAPI colour states (0/1/2/3/4 white at 2.0°, 2.7°,
  3.0°, 3.3°, 4.0° for a 3.0° glide path) from the scene eye.
- `fgviewer::airport_lights::tests::{day_night_visibility_and_brightness_gate_the_lights,
  the_angle_table_and_distance_coefficient_come_from_the_tree}` cover the gate,
  the five-state intensity and the angle/distance properties.
- `fg-assets/src/airport_lights/settings.rs` tests the angle/factor formulas;
  `airport_lights::tests::the_angle_table_and_distance_reduction_shape_the_intensity`
  checks the overhead floor and the 5 km reduction on real fixture poses;
  `fg-launcher/src/airport.rs::migration_tests` checks the v1 → v2 beam
  migration.
- `fg-launcher/src/airport.rs` tests the JSON round-trip, clamping and the 5
  distinct intensity states; `GET/POST /api/airport` verified against a
  temporary `XDG_CONFIG_HOME` (file created, values persisted, live push).
- Close-up day render shows the 3D pole on the apron/edge; night close-up
  shows the bloom halo of the yellow threshold-edge lamp.

## Not supported yet

- Taxiway edge/centerline lights and apron lights: `apt.dat.ws3` ships
  paint/light codes on pavement/line nodes (millions of rows), but the light
  code values are not documented in the local data and LOWI has none; not
  guessing the mapping. TerraSync `.groundnet.xml` routes are centre paths, not
  light geometry.
- Approach systems use a generic per-code layout, not the airport's exact
  lamp positions; PAPI sector ignores horizontal approach azimuth.
- Lights are not distance-culled per lamp (the 10 nm airport set is uploaded
  as one group).

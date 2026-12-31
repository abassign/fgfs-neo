# OpenStreetMap geography: FlightGear's own system and the Rust port plan

Status after C224: the `[OSM]` tab loads **all** TerraSync object layers
around the aircraft — `Roads/` (`OBJECT_ROAD_*`/`OBJECT_RAILWAY_*`),
`Buildings/` (`OBJECT_BUILDING_MESH_*` + procedural `BUILDING_LIST` city
fabric with shadows), `Trees/` (`TREE_LIST` crossed-quad forests with the
region material atlas), `Pylons/`, `Details/`, `Objects/`
(`OBJECT_SHARED`/`OBJECT_STATIC` AC3D/XML models; generated meshes in
`Pylons/`). All categories have their own checkbox in the `[OSM]` panel (plus
*Tutti*), live via `/sim/rendering/osm/*` and remembered. The six night-light
sliders (`/sim/rendering/osm/night/*`: 2700 K / sodium / LED percentages and
their brightnesses) set the colour and density of the emitted night light; the
shader applies them live to the FG lightmaps (windows, roads) and to the baked
street-light spill, so moving a slider needs no OSM reload (C231). C223b fixed the
`BUILDING_LIST` axes (X south, Y east) that put mountain houses in the sky.
C226/C227 add a **road-network cleanup task** (`osm_roads.rs`): the `Roads/`
AC3D layer is parsed with its UVs, Taubin-smoothed, raised 30 cm with a
trapezoid embankment (30 cm out / 40 cm down) so terrain never cuts it;
collinear seams are bridged, junction legs clustered and filled with asphalt
patches plus stop lines/zebra crossings, and railways are loaded even in
detailed mode. Note: the 2021 TerraSync OSM layer lacks newer streets that
appear in the photoscenery; AC material colours are overridden to white
because `MATERIAL default` is rgb 0 0 0 in the generated files.
Not yet ported: **draped line features** (`LINE_FEATURE_LIST`),
`OBJECT_SIGN`, lane arrows/traffic signs, GPU instancing/LOD (frame 17.3 ms
with everything on at 1200×800).

This note records how FG does it (the reference to port) and the planned Rust
structure. It is the design input for the next passes on the `[OSM]` part.

## FlightGear reference (SimGear/FlightGear 2024+)

All entry points are in `simgear/scene/tgdb/ReaderWriterSTG.cxx`; the data
loaders and renderers live in the same directory, the shaders and effects in
`$FG_ROOT` (`Shaders/HDR`, `Effects`, `Materials`).

### STG tokens (per bucket in `TerraSync/<Layer>/<base>/<index>.stg`)

| token | file | what |
|---|---|---|
| `OBJECT_BASE`, `OBJECT *.btg` | `Terrain/` | terrain mesh (already loaded) |
| `OBJECT_ROAD_DETAILED/ROUGH` | `Roads/*.ac` | pre-baked road ribbons (C220) |
| `OBJECT_RAILWAY_DETAILED/ROUGH` | `Roads/*.ac` | pre-baked railway ribbons (C220) |
| `OBJECT_BUILDING_MESH_DETAILED/ROUGH` | `Buildings/*.ac` | pre-baked osm2city building meshes (C220) |
| `BUILDING_LIST <file> <material> lon lat elev` | `Buildings/*.txt` | **procedural buildings** (`SGBuildingBin`) |
| `TREE_LIST <file> <material> lon lat elev` | `Trees/*.txt` | **instanced forests** (`TreeBin`) |
| `LINE_FEATURE_LIST <file> <material>` | `Roads/` (newer data) | **draped ribbons** (`LineFeatureBin` + `VPBLineFeatureRenderer`) |
| `OBJECT_SHARED <model> lon lat elev hdg [range]` | `Pylons/`, `Details/`, `Objects/` | shared AC3D/XML models (pylons, poles, airport objects, …) |
| `OBJECT_INSTANCED <model> <file>` | – | instanced models |
| `OBJECT_LIGHT`, `LIGHT_LIST` | `Details/` | ground lights |

Toggles: `/sim/rendering/random-buildings` (procedural buildings, default on)
and `/sim/rendering/random-vegetation` (trees, default on); LOD via
`/sim/rendering/static-lod/line-features-lod-level` and
`line-features-min-width` per LOD level.

### Buildings with walls and roofs (`BUILDING_LIST`)

`SGBuildingBin` (`SGBuildingBin.cxx`/`.hxx`) reads a text file where every line
is one building, relative to the list anchor (`lon lat elev` in the STG), with
`+X = east`, `+Y = north` metres and `Z` height above the anchor elevation:

```text
X Y Z R B W D H P S O F WT RT
```

- `X Y Z`: centre of the front face (m, east/north/up);
- `R`: rotation in degrees around the front-face centre (normalised to 0..1 in
  the instance attributes);
- `B`: building type 0 small / 1 medium / 2 large;
- `W D H`: width, depth, height in metres (height excludes the roof);
- `P`: pitched-roof height (0 = flat);
- `S`: roof shape — 0 flat, 1 skillion, 2 gabled, 3 half-hipped, 4 hipped,
  5 pyramidal, 6 gambrel, 7 mansard, 8 dome, 9 onion, 10 round, 11 saltbox;
- `O`: roof ridge orientation 0 parallel / 1 orthogonal to the front face;
- `F`: number of floors;
- `WT`, `RT`: wall and roof texture indices (6 small + 6 medium + 4 large
  wall/roof blocks in the atlas).

If `W == 0` the entry is a "seed" and dimensions/textures come from the
material's random definitions (`Materials/regions/global-summer.xml`:
`building-small-ratio`, `building-small/medium/large-min|max-width|depth|floors`,
`building-*-pitch-ratio`, `building-texture`, `building-range-m`, …).

Rendering is **GPU-procedural** (`Effects/building.eff` →
`Shaders/HDR/model_building.vert`):

- one base building geometry (walls + flat/hipped roof template with face
  selector in the vertex colour: front/back, roof, roof-top, side) is drawn
  **instanced** with vertex attributes 6/7/10/11/12/13 = position, scale
  `(depth, width, height)`, packed rotation + wall/roof texture indices, pitch
  height and rooftop scale;
- the vertex shader rotates/scales the template, shapes the roof (pitch height,
  gabled/hipped rooftop scaling from `attribute2/3`), and computes the atlas UV
  from wall/roof block offsets and the floor count;
- textures are `Textures/buildings.png` (+ normal/ORM maps), PBR effect
  `Effects/building`, no shadow casting (`hdr-shadow` disabled).

### Trees (`TREE_LIST`)

`TreeBin` (`TreeBin.cxx`/`.hxx`) reads a text file of plant positions relative
to the STG anchor: `X Y Z [A B C]` (metres east/north/up; optional underlying
terrain normal, default `0 0 1`). Each list carries a material name
(`DeciduousBroadCover`, `SubUrban`, …) from `Materials/regions` with
`tree-texture` (an atlas of `tree-varieties` sprites), `tree-height-m`,
`tree-width-m`, `tree-range-m`, `tree-effect`.

The renderer draws **one instanced geometry per list**: three crossed quads
(`NUM_QUADS = 3`, UV strips of the atlas), instance positions in attribute 6;
`Effects/tree.eff` → `Shaders/HDR/tree.vert`/`tree.frag` choose the variety
from a hash of the instance position, apply a random rotation and scale, wind
shear, the Voronoi forest-density effect, and season/snow rows of the atlas.
Trees are alpha-tested crossed billboards (not shadow casters, foliage shadow
alpha 0.5).

### Line features (`LINE_FEATURE_LIST`)

`LineFeatureBin` reads a text file; each line is one polyline:

```text
W attr A B C D lon0 lat0 lon1 lat1 lon2 lat2 …
```

- `W` width in metres; `attr` attribute bit mask; `A B C D` generic
  attributes (material-dependent: e.g. edge lights / offsets);
- `lon lat` pairs are geodesic; the loader converts them to ECEF.

`VPBLineFeatureRenderer.cxx` builds the geometry per tile and per material
(`OSM_Road`, `OSM_Railway`, `ws30-road-*`, … from
`Materials/base/materials-base.xml`):

- clip the polyline to the VPB tile, project every node onto the **terrain
  mesh** (`getMeshIntersection` + `VPBElevationSlice`), so the ribbon follows
  the real ground elevation instead of a baked height;
- extrude a ribbon of width `W` along the draped polyline, with the material
  texture strip (`line-feature-tex-x0/x1`, `ysize` for V along the length),
  normals and, where the material asks for it, edge lights
  (`light-edge-offset/left/right/spacing/height`);
- LOD: features narrower than `line-features-min-width` are dropped at far
  LOD levels (`line-features-lod-level`); the road effects `Effects/road-high/
  mid/low` vary density/speed with distance.

This is what makes roads follow hills and valleys cleanly; the legacy
`OBJECT_ROAD_*` AC meshes (what C220 loads) carry their own heights from the
generation time and are not draped.

### Shared models (`Pylons`, `Details`, `Objects`)

`OBJECT_SHARED` places an AC3D or XML model at `(lon, lat, elev, heading)`
using FG's `makeZUpFrame` (local axes: X south, Y east, Z up — the same frame
as our AC3D parser) and the model's own `<offsets>`; `Pylons/` uses
`Models/Power/generic_pylon_25m.ac`, `Details/` poles and furniture, `Objects/`
airport objects. No instancing in our renderer yet: they can be merged as
static geometry per tile or batched by model.

## What C220 does today, and its limits

- Loads `OBJECT_ROAD_*` / `OBJECT_RAILWAY_*` and `OBJECT_BUILDING_MESH_*` AC
  meshes from `Roads/` and `Buildings/`, placing them at the STG anchor with the
  verified FG local axes; textures from `$FG_ROOT/Textures/osm2city/`.
- `OsmOptions { roads, railways, buildings, detailed }`, live via
  `/sim/rendering/osm/*` and the `[OSM]` launcher tab.
- Limits:
  1. **No draped line features**: roads/railways use baked AC heights; measured
     mean terrain mismatch in the Ötztal is ~4 m (valley roads float or sink
     where the 2021 OSM height differs from the current terrain);
  2. ~~**No procedural cities/roofs**~~ — **done in C223**: `BUILDING_LIST` is
     parsed into cell-batched meshes with atlas UVs and roof shapes, casts
     shadows; no GPU instancing/LOD yet (frame 7.0 → 11.3 ms over Innsbruck at
     1200×800);
  3. ~~**No trees**~~ — **done in C224** (`TREE_LIST` crossed quads, alpha-cutout);
  4. ~~**No details / objects**~~ — **done in C224** (`OBJECT_SHARED`/
     `OBJECT_STATIC` from `Pylons`, `Details`, `Objects`); still missing
     `LINE_FEATURE_LIST` (draped roads/power lines/bridges) and `OBJECT_SIGN`;
  5. **No LOD/fade**: detailed vs rough is a global switch; high-poly pre-baked
     meshes (≈474k triangles for 9 buckets around LOWI) are always drawn in
     full;
  6. road materials are plain textured AC3D, not the `road-high/mid/low`
     effects.

## Rust port plan (next passes)

One module per mechanism (ADR 0004 / A23 pattern), data-oriented, no per-object
meshes in the hot path; fixtures from the real text formats; sizes < 500 lines.

1. **STG layers** (`fg-assets/src/scenery.rs` + new `osm/stg.rs`): parse the
   tokens of the table above into typed entries per bucket; keep the existing
   AC3D path as fallback.
2. **Buildings** — **C223 slice done** as `fg-assets/src/osm_buildings.rs`
   (CPU merged per 1 km cell, not the GPU instanced shader yet). Remaining:
   GPU instancing / LOD. Original plan:
   - parse `BUILDING_LIST` text (14 fields) into `BuildingInstance` (SoA:
     position/rotation/scale/pitch/roof/floors/tex indices) with the anchor
     transform and `f32` relative to the tile origin;
   - material/random definitions from `Materials/regions` (`building-*`
     parameters, `building-texture`, range);
   - GPU: instanced base geometry + vertex-shape logic from
     `model_building.vert` (walls, roof shapes 0/2/4/5 first, then the rest),
     atlas UV from `Textures/buildings.png` block layout (64×32 px blocks in
     2048²), per-instance attributes (position, scale, packed rotation and
     wall/roof indices, pitch, rooftop scale);
   - toggle `/sim/rendering/random-buildings`, LOD by material range.
3. **Trees** (`fg-assets/src/osm/trees.rs` + `fg-render` instanced billboard
   pass): parse `TREE_LIST` positions and material name; atlas from
   `tree-texture`, `tree-varieties`, height/width/range; crossed quads
   instanced; subset of `tree.vert` (variety hash, random rotation/scale, forest
   density) — wind/season can come later; toggle
   `/sim/rendering/random-vegetation`.
4. **Draped line features** (`fg-assets/src/osm/lines.rs` + `fg-render` ribbon
   pass): parse `LINE_FEATURE_LIST` (`W attr A B C D lon lat…`), clip to the
   tile, sample our terrain height grid/BTG mesh along each segment
   (`getMeshIntersection` equivalent), extrude ribbons with width/UV strip from
   the material (`OSM_Road`/`OSM_Railway`/`ws30-road-*`), LOD by width and
   distance; reuse for roads/railways and later power lines/bridges.
5. **Shared models** (`fg-assets/src/osm/shared.rs`): `OBJECT_SHARED` placement
   with the existing AC3D/XML loader for `Pylons/`, `Details/`, `Objects/`
   (merge per bucket, or instance by model when the count justifies it).
6. **`[OSM]` tab**: extend the four current toggles with *Città*, *Tetti*
   (roofs), *Alberi*, *Elettrodotti*, *Ponti*, *Dettaglio/LOD* and a quality
   slider; map to `/sim/rendering/random-buildings`, `random-vegetation` and
   `/sim/rendering/osm/*`; live reload as C220 does.

Acceptance criteria per step: fixture tests for each text format; real LOWI
9-bucket load measured (parse ms, instance/mesh/triangle counts, GPU upload
MB); frame-time budget (< 8 ms CPU/GPU at 1440p) and `scripts/smoke.sh`;
deterministic screenshot against `assets/reference/` for a city tile and a
valley road; roads draped on terrain with the 4 m mean error gone.

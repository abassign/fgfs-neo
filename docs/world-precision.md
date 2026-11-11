# Big-world precision: the "noise" on cockpit panels (C97)

This document explains a defect that **looked** like a material, shadow or
reflection problem but was in fact **numerical precision**: the coplanar layers
of the instrument panels (0.2 mm apart) are not representable in `f32` when the
aircraft sits ~1,300 m away from the scene origin. Read this before touching
cameras, placement, draw-group matrices or scenery streaming.

---

## 1. Symptoms (how it showed up)

- On the **instrument panel**, and on every object that has an engraved-letters
  panel *underneath* it, there was a "noise"/"reflection" effect that **changed
  while moving the camera**, as if surfaces were swapping.
- Isolating the part (`./part.sh Cockpit`) made the defect **disappear**.
- It did not depend on: shadows (`--no-shadows` pixel-identical), lights
  (`FG_LIGHT_GAIN=0` identical), sky (`--no-sky` identical), TAA (`--frames 1`
  worse, `--frames 24` only slightly better), nor on the surface being
  transparent (with a magenta background the panel colour did not change: it is
  opaque).

## 2. Why: `f32` cannot resolve 0.2 mm at 1,300 m

The scene uses **ECEF-relative** coordinates whose origin is the tile centre
(`# gbs` in the OBJ). A tile sits ~1,000–1,500 m away from the aircraft, and
vertices reach the GPU as `f32` (all `mat4` are `f32`).

Representation step (`ulp`) of an `f32`:

| distance from origin | `f32` step |
|---|---|
| 1 m | 0.00012 mm |
| 10 m | 0.00095 mm |
| 100 m | 0.0076 mm |
| 500 m | 0.031 mm |
| **1,300 m (LOWI)** | **0.122 mm** |
| 5 km | 0.49 mm |
| 20 km | 1.95 mm |

The panel layers are **0.2 mm** apart: at 1,300 m the `f32` step is the same
order of magnitude. The chain `world = model · vertex` followed by
`clip = view_proj · world` subtracts numbers around 1,300 and produces numbers
around 1: the absolute error lands exactly on the few tenths of a millimetre that
separate the layers. The depth comparison (`Depth32Float`, `LessEqual`) can no
longer be stable: **every camera movement reshuffles the winner**, which is the
"reflection that moves" you see.

This is not a depth-tolerance issue: at 0.5 m our depth resolution is ~0.2 µm
(see C88). The problem is **upstream**, in the floating-point position of the
vertices.

## 3. How to measure it (reusable method)

### 3.1 Sensitivity test: 0.001° of heading

Two renders that differ **only by 0.001° of heading** (an invisible move:
0.02 mm at 1 m). Count pixels changing by more than 20 levels. A healthy
renderer changes only a few pixels (edges of thin geometry); a renderer with a
depth tie changes hundreds or thousands.

```bash
for h in 80 80.001; do
  ./target/release/fgviewer --aircraft $G91/Models/G91-R1B.xml --aircraft-root $G91 \
    --only Cockpit --view 0 --look-pitch=-40 \
    --obj /tmp/fgviewer-test-lowi.obj --at $LAT,$LON,$ALT,$h \
    --out /tmp/flip-$h.png --width 900 --height 600 --frames 3
done
python3 - <<'PY'
from PIL import Image, ImageChops
a=Image.open('/tmp/flip-80.png').convert('RGB'); b=Image.open('/tmp/flip-80.001.png').convert('RGB')
px=list(ImageChops.difference(a,b).getdata())
print(sum(1 for p in px if max(p)>20))
PY
```

### 3.2 Control: near origin vs far origin

Run the same test with the `# gbs` line of the OBJ moved **onto the aircraft**
(coordinates drop from 1,300 m to ~2 m). If the flipped-pixel count collapses,
precision is the cause: this is the experiment that closed the diagnosis.

### 3.3 Who is the culprit: object-ID probe

```bash
--probe-objects --probe-at 479,504
```

Every mesh is drawn with a unique colour (its index). That colour goes through
TAA + ACES + sRGB, so it is inverted with a LUT to recover the index. With two
different headings on the same pixel you read the **two meshes fighting for that
pixel**: in our case `top (Meshed)` vs `top_light (Meshed)`.

### 3.4 Measured numbers (LOWI, instrument panel, 900×600)

| configuration | pixels flipped by 0.001° |
|---|---|
| before the fix (tile origin 1,300 m away) | **2,662 (0.493%)** |
| after the fix (floating origin) | **6–25 (0.001–0.005%)** |
| theoretical control: origin 2 m away | 9 |
| two identical runs (determinism check) | 0 |

## 4. The fix: floating origin in `f64`

**Single rule**: *no absolute scene coordinate may reach the GPU as `f32`;
everything that is `f32` must be relative to an origin close to the camera, and
the subtraction must be done in `f64`.*

Implementation (C97):

| piece | file | what it does |
|---|---|---|
| `f64` helpers | `crates/fg-scene/src/geo.rs` | `geod_to_scene64`, `geod_to_scene_shifted`, `placement_matrix(..., shift)` |
| shift selection | `crates/fgviewer/src/main.rs` | `shift = geod_to_scene64(origin, lat, lon, alt)` of the aircraft, in `f64` |
| aircraft model | same | `placement_matrix(..., shift)`: **small** `f32` translation |
| groups (terrain, submodels) | same | draw-group matrix `translate(-shift)` |
| camera | same | `eye`/`target` via `geod_to_scene_shifted` (`f64` → `f32`) |
| orbit | same | bounds are shifted before `Camera::orbit` |
| window | `crates/fgviewer/src/window.rs` | shift fixed at the first live pose; `View::center` and the static group shifted |

The terrain may stay baked in its own origin: its `f32` step (0.12 mm) is
irrelevant for scenery, and the draw-group matrix brings it into the shifted
frame.

### Why a depth bias is not enough

A per-mesh `layer` (stable rank, NDC bias like `glPolygonOffset`) was tried
first: it does not help, because *both* surfaces carry the same ~0.1 mm position
error. A global bias cannot reconstruct information that was already lost: the
fix must happen **before** the projection. (`MeshPose::layer` remains as a
tie-break for *exactly* coplanar meshes, with `eps = 1e-7`: effectively inert.)

## 5. Traps already paid for

1. **Camera left outside the shifted frame** → empty window: the scene moves,
   the camera does not. Any new camera path must use `geod_to_scene_shifted`.
2. **Measuring "grain" on different content** → false negative: the
   near/far-origin comparison must use the *same* scene and the *same* image,
   otherwise brightness/orientation differences hide everything.
3. **Rank clamping** (`layer.min(400)`) → two meshes beyond 400 get the same
   bias, so there is no tie-break. If a rank is used, it must be justified.
4. **ID probe behind the tonemap** → the bytes you read are not the index: you
   need the LUT (ACES + sRGB), or a path that writes the id without tonemapping.
5. **Noise is not always `f32`**: before concluding, check shadows, lights, sky,
   TAA and transparency — here all of them were ruled out by measurement.

## 6. When it will come back (and how to prevent it)

- **Scenery streaming**: once tiles are loaded around a double-precision world,
  the shift must be recomputed (e.g. snapped to 64 m) when the camera moves far,
  and geometry must be reloaded or shifted per group.
- **`f64` FDM**: the aircraft position must stay `f64` all the way to the matrix;
  never go through intermediate `f32`.
- **New cameras/views/probes**: always go through the shifted frame.
- **Regression test**: the 0.001° test (section 3.1) must run whenever cameras,
  transforms or precision are touched. Acceptance threshold: **< 0.05%** of
  pixels changed (currently 0.001–0.005%).

## 7. Regression test (ready to run)

```bash
# movement sensitivity: must stay < 0.05% (currently 0.005%)
./scripts/precision-check.sh
```

The script redoes the two renders (heading 80.000 / 80.001), counts the changed
pixels and **fails** above the threshold, so a precision regression shows up
immediately instead of being noticed by eye while moving the window.

## 8. References

- C88 (depth maths: why it was not tolerance), C85 (anomalous bounds),
  C96 (object-ID probe), C97 (this fix) in `../docs/CHANGES.md`.
- Part isolation tool: `docs/debug-parts.md`.
- Images: `assets/debug/parts/floating-origin-prima-dopo.png`,
  `pannello-*`, `sonda-id-*`.

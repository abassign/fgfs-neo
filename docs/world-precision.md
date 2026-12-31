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
# temporal class, moving camera: must stay < 1.5% (currently 0.754%, §9)
./scripts/taa-motion-check.sh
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

## 9. The second cause of the same symptom: TAA without reprojection

Section 2 explains the "noise that moves with the camera" as `f32` precision, and
section 7 keeps it fixed. There is a **second** defect with the same visible
symptom — the engraved panel layers *blending into each other* — that a still
render can never show: it only exists while the camera moves (taxiing).

### 9.1 Measured facts (not hypotheses)

The G91 cockpit (`Models/Parts/Cockpit/cockpit.ac`) has no textures: the
engraving is real geometry, in objects paired by name. Distance of the
engraving surface from the plane of its base panel:

| base | engraving | vertices | separation |
|---|---|---|---|
| `black 1 (Meshed)` | `black 1 text (Meshed)` | 50 / 2585 | **0.583 mm** |
| `black 2 (Meshed)` | `black 2 text (Meshed)` | 64 / 925 | 0.546 mm |
| `red (Meshed)` | `red text (Meshed)` | 62 / 6103 | 0.551 mm |
| `lateral_left/right (Meshed)` | `… text (Meshed)` | 566/218, 6812/3622 | 2.550 mm |

So the critical separation is ~0.55 mm (not 0.2 mm), and the depth/precision
class is ruled out by measurement in the taxiing range:

| distance from the shift origin | `f32` step | margin over 0.55 mm |
|---|---|---|
| 500 m | 0.031 mm | 18× |
| 1 km | 0.122 mm | 4.5× |
| 5 km | 0.488 mm | 1.1× (C97 returns) |

`./scripts/precision-check.sh` on the current build: **5 pixels (0.001%)**.
Shadows are inert on that view (`--no-shadows` pixel-identical), so the depth
side of the pipeline is fine.

### 9.2 The cause: the history is stale, and variance clipping cannot see it

`shaders/taa.wgsl` samples the history at the **same UV**: there are no motion
vectors and no reprojection. While the camera moves, the history holds the
previous pose, and the letter geometry sits sub-pixel from its own ghost. The
variance clamp is no defence: the 3×3 window of the current frame *contains both
layers* (panel and engraving), so the stale history passes the clamp and is
averaged in. The result is exactly the reported "mixing".

### 9.3 How it was measured: `--move-per-frame`

A still render cannot reproduce it, so `fgviewer` grew a bench hook:

```bash
# sharp ground truth (frames=1: no history, jitter zero)
fgviewer … --frames 1                                  --out /tmp/sharp.png
# same final pose, but reached while moving: TAA active on a stale history
fgviewer … --frames 13 --move-per-frame 0.02,0,0       --out /tmp/moving.png
```

The step is relative to the **end** of the run, so both shots land on the same
pose and the difference isolates the history. 0.02 m/frame at 60 fps is a
1.2 m/s crawl. Cockpit view, LOWI, G91, 1200×800, pixels differing by >20 levels
against the sharp shot:

| configuration | ghost: moving vs sharp | jitter: 13 vs 14 frames, same pose |
|---|---|---|
| still, 13 frames (converged AA) | 0.628% (mean 0.55, p99 12) | — |
| **no gate** | **4.159%** (mean 3.88, p99 43) | 0.000% |
| moving, 25 frames, no gate | 4.155% (mean 3.90, p99 44) | — |
| history gate only | 0.754% (mean 0.71, p99 11) | **1.456%** |
| gate **and** jitter gated | **0.000%** | **0.000%** |

The second column is the trap this defect hides: with the history dropped, the
sub-pixel jitter is no longer averaged by anything, so every frame is offset by a
random ±0.5 px — the engraving *shimmers* while the camera moves, which reads as
"the same mixing" to the eye. Measured as the difference between two runs that
end on the **same** pose and differ only in how many frames they took to get
there (13 vs 14): 1.456% of the pixels before, 0.000% after gating the jitter.

### 9.4 The fix: `TAA_MOTION_GATE_PX`

The whole pass now lives in `crates/fg-render/src/taa.rs` (pipeline, bind group,
jitter sequence and `MotionGate`; `lib.rs` went 2819 → 2791). `MotionGate` keeps
the previous *un-jittered* `view_proj`, projects the points 1 m / 10 m / 100 m
along the view axis with both and takes the largest screen-space displacement in
pixels. Above `TAA_MOTION_GATE_PX` (**1 px**) the blend weight becomes 1.0 (current
frame only) **and the jitter is switched off**: a jitter with nothing to average
it is pure shimmer. Below the threshold, `TAA_BLEND` and the jitter as before.
Aliasing is invisible in motion (the geometry is still 4x MSAA), ghosting and
shimmer are not; when the camera stops the accumulation resumes and converges.

The bench hook is `crates/fgviewer/src/bench.rs` (`--move-per-frame`), so the
measurement above is reproducible without the window.

Regression test: `./scripts/taa-motion-check.sh` (ghost < 1.5%, jitter < 0.2%,
both now 0.000%: in motion the render is pixel-identical to a sharp shot).

### 9.5 What this does not fix yet

- **Moving parts with a still camera** (needles, rotors, spinning drums) still
  pass through an unreprojected history; if it shows, the gate has to look at
  animated poses, not only at the camera.
- **Proper reprojection** (depth + previous `view_proj` → history UV) is the
  real answer and would keep the AA while moving. It needs the depth buffer
  sampled in the TAA pass and a UV clamp; not done, because the gate already
  removes the visible defect at a fraction of the cost.
- **~~The live shift is frozen at the first pose~~ — fixed (C171b).** It used to
  be `scene.shift.get_or_insert_with(...)`; the maintainer reported exactly what
  the table above predicts: *"in flight the aircraft vibrates more and more as it
  gets further from take-off, as if the calculations kept take-off as the
  reference"*. They did: at 10 km the `f32` step is 0.98 mm, i.e. worse than the
  0.55 mm panel layers, so the model was re-quantised every frame.
  **The shift now follows the pose on every rendered frame**
  (`crates/fgviewer/src/origin.rs`, `follow()`), with no threshold: a threshold of
  512 m is invisible at taxi speed but a **visible jump every ~2 s at 250 m/s**,
  which is exactly the "it seems to recalculate every 1.5-2 s" the maintainer
  reported after the first attempt. Following keeps the largest drawn coordinate
  at the model's own few metres (an `f32` step of microns, 580x under the panels)
  and never jumps, because `aircraft_model`, `view.center`, the draw groups and
  the ground probe are all rebuilt from `shift` in that same frame.

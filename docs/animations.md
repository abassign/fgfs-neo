# Animations: what is live, what is missing

Inventory aligned with the types FlightGear registers in
`simgear/scene/model/animation.cxx` (`makeAnimation`). The rule stays the one in
`AGENTS.md`: implement the FG mechanism, not the aircraft's special case.

| FG type | status | notes |
|---|---|---|
| `translate`, `rotate`, `spin`, `scale` | ✅ | `<interpolation>` (C72), `factor`/`offset`/`min`/`max`, `center`/`axis` |
| `select` | ✅ | visibility from `<condition>` |
| `material` | ✅ | `transparency`/`emission`/`diffuse`/**`ambient`**/**`specular`** (C76) + `<texture>`/`<texture-prop>` (C71) |
| `noshadow` | ✅ | casts no shadows |
| `locked-track` | ✅ | airbrake, hook; the `slave-name` 2-DOF case is missing |
| `dist-scale` | ✅ | scale with eye distance |
| `textranslate`/`texrotate` | ✅ | UV animation (drums, needles); `textrapezoid`/`texmultiple` still missing |
| `timed` | ❌ | time-driven rotations (blinkers, slow fans) |
| `flash` | ❌ | property-driven flashing |
| `pbr` (PBR material) | ❌ | per-object normal map/roughness (tied to `liveries_00N.eff`) |
| `light`, `billboard` | ❌ | sprites: effects pipeline (F3) |
| `pick`, `knob`, `slider`, `touch`, `range`, `interaction` | ❌ | 3D mouse interaction, not rendering |

## Rotation centre and axis (important, C98)

`<rotate>`/`<spin>` take either a `<center>` plus an axis **vector**
(`<axis><x/><y/><z/></axis>`) or an axis given as a **line through two points**
(`<x1-m>...<z2-m>`). SimGear (`SGAnimation::readRotationCenterAndAxis`) derives:

- axis = `v2 - v1`;
- **rotation centre = the midpoint of `v1`/`v2`** (a point *on* the hinge line);
- a declared `<center>` overrides it.

Getting this wrong is invisible in the XML and spectacular on screen: rotating
about the model origin instead of the hinge line throws the part away. That is
how the G91 main landing gear ended up "up, rotated 90 degrees" (C98). A point
on the line must stay fixed by the rotation - see the regression test
`two_point_axis_rotates_around_the_hinge_line` in `fg-assets/src/anim.rs`.

## Diagnostics

- `log::info!("animations not evaluated: {…}")` for every XML: lists the
  `<type>`s that move nothing (it used to be `debug`, so the hole was invisible).
- `log::warn!("animations: N condition properties missing …")`: a `<condition>`
  on a non-existent property is **false** and **hides** the part. This is the
  first thing to check for a "panel that does not show up".
- `--dump-anim [filter]`: per-mesh matrices after evaluation.
- `--dump-meshes`: per-mesh blend, opacity, shadow, two-sided, material,
  diffuse/emission, texture.
- `./part.sh <path|name>`: isolate one piece and look at it (see
  `docs/debug-parts.md`).

## Livery → animations

The livery is not just a texture: `set_livery.nas` also writes the fields the
`<animation>`s read into `/sim/G91/liveries/active/*` (`PANR1`,
`recognition_gauges`, `advanced_gauges`, `tacan_nav_active_state`, `diffuse`,
`specular`, `metallic`, `roughness`, …). Activating the catalogue (C72/C76)
copies **all** scalar fields of the chosen entry, so a new field needs no code.

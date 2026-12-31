# Per-part debugging: isolating a piece of the aircraft

Answers the question "is this part wrong, or is the context wrong?" without
commenting out `<model>` entries in the aircraft XML (that is FlightGear data
and is never edited). Filtering happens **at load time**.

```bash
./part.sh Radio/PTR175                      # a sub-model (path)
./part.sh Radio/PTR175 --yaw 90 --pitch 12 --zoom 3.0
./part.sh knob_freq_1                       # by AC3D object name
./part.sh Cockpit --object needle           # path + object filter
```

The bench loads no terrain, needs no `--at` and frames the part by itself
(`Camera::orbit` on the selection bounds, with `near` proportional to the
radius).

## Filters (two independent axes)

| argument | filters | match |
|---|---|---|
| `--only <text>` | **geometry** files (`.ac`) | resolved path |
| `--only-object <text>` | **objects** inside the `.ac` | name, "contains" |
| `--skip <text>` / `--skip-object <prefix>` | exclusions (they win) | as above |

Why geometry and not `<model>` entries: `Radio/PTR175` lives **under**
`Canopy.xml`, so pruning the parent would never reach the grandchild. All XMLs
are loaded (cheap, ~1 s), geometry is not. The `<path>` declared in XMLs is
often just the file name (`PTR175.ac`), which is why the *resolved* path is
matched.

## Same framing, different selection

Comparing "isolated" with "in context" needs the same camera. The log prints the
values used:

```
framing: centre=(-2.7621,-0.3672,0.1199) radius=0.1429 m
```

and they can be reused:

```bash
./part.sh Lateral_Panels_Left --center -2.7621,-0.3672,0.1199 --radius 0.1429 \
    --yaw 90 --pitch 12 --zoom 3.0
```

## Which pixel is what: object-ID probe

```bash
./target/release/fgviewer ... --probe-objects --probe-at 479,504 --probe-at 520,380
```

Every mesh is drawn with a unique colour (its index). That colour goes through
TAA + ACES + sRGB, so it is inverted with a LUT (both curves are monotonic) to
recover the index. The log prints, for each requested pixel, mesh name, blend,
opacity, material and texture, then an area histogram. This is how
`top`/`top_light` were identified in C97.

## What covers the frame: `FG_DUMP_VISIBLE=1`

The probe answers "what is this pixel"; this answers "what is *most of the
screen*" — the question a report like *"a solid grey plane invades the cabin"*
really asks. Every 2 s one log line per mesh, largest projected-bounding-box
coverage first (top 12), with transparency class, triangles and world size:

```bash
FG_DUMP_VISIBLE=1 ./launcher.sh      # the launcher passes the environment on
```

The cockpit view of the G91 at LOWI prints, in order, the runway decal
(`lf_dbl_solid_yellow`, 100%), the taxiway marks and then the canopy:
`F_canopY_ant` (47.7%, Opaque, 16500 tri, 1.01x0.37x0.28 m). A mesh that should
not be there shows up by name without touching any data file.

Cost and limits: rest-pose bounds only (an *animated* blow-up is caught by the
loader's "mesh fuori scala" warnings, not here); no per-pixel transparency; the
dump is throttled, so it prints the frame it happens to catch — reproduce for a
few seconds, then read the last block in the log.

## Known gap: too many parts for a flag

A G91 model has ~2,750 meshes: `--only-object` works for an already identified
suspect, not for browsing. A **part browser** is needed (planned, not built):

- `fg-parts`: reads the model tree (XML + `.ac`) and produces a **JSON index**:
  path, object name, bounds, texture, material, triangle count;
- local page (like the launcher) with a tree, checkboxes and thumbnails: every
  object rendered to a small cached PNG;
- "open this part" = invoke `fgviewer --only/--only-object` with the camera
  computed on the object;
- optional extraction of the object into a standalone `.ac` (or OBJ) for other
  tools;
- the same infrastructure will serve the **reduced scene** use case (several
  aircraft together, only the needed parts).

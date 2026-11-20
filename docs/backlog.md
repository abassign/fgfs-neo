# Backlog (open, measured, waiting for a decision)

Items are kept here so they do not get lost; each one already has a measurement
or a diagnosis behind it.

## 1. Where JSBSim takes the 1.456 m gear height from (C99)

Measured: the G91 rests with `h-agl = 4.7788 ft` (1.456 m) and that value does
**not** move when the bogey `<z>` is changed (`0`, `-43.1/-44.7`, `-100 in` all
give 4.7788 ft). The visual gear puts the tyres 1.095 m (mains) and 1.135 m
(nose) below the CG.

Workaround in place: the live path aligns the model to the FDM contact (tyres at
0.00 m from `alt - agl`, `contact_offset` ≈ -0.06 m).

To do: find where the contact height comes from in `FGLGear`/`FGInitialCondition`
(`Ts2b * (vXYZn - vXYZcg)`, `GetContactPoint`) so the data can describe it and
the workaround can go away.

## 2. Cockpit interaction (C101, C102)

See `docs/interaction.md`. Done: container-XML animation inheritance (136 picks
on the G91), per-file mesh ranges (`sw_south` is five different switches),
picking (unprojected ray, AABB + triangles, nearest hit), FG's selection rule
(first pick on the node path that accepts the button, `<visible>` and
`<condition>` respected), execution (bindings + Nasal runtime), the window's
left click and the FDM command channel.

Done in C103: `<mod-up>`/`<release>`, `<hovered>` with `x`/`y`, `<repeatable>` and
`<interval-sec>`, `<cursor>`, knobs/sliders (click on release, drag with
`drag-scale-px`, dead zone, shift list, wheel), and the FlightGear write path
(`POST /run.cgi`), measured against a live FG (battery switch 0 -> 1, JSBSim
`-pos` follows).

Open:

1. **FG parity check**: a click in FG and the same pixel here should set the same
   property (the node-path depth ordering is approximated by load order);
2. `dialog-show`/`reset` outcomes of a click (a menu binding can ask for a
   dialog; today it is logged);
3. the remaining UI of a cockpit: tooltips (`update-hover`) and the
   `<vncaction>` elements (rare, not implemented).

## 3. Lighting and material leftovers

- `<dim-factor>` of a light whose property is missing evaluates to **1.0**
  (`fg-assets/src/lights.rs`); FG has those properties and the UV/cabin lights are
  off on the ground. Proposed default: 0 (same rule as C76's emission).
- Cockpit ambient: the shader uses a constant `ambient = 0.25`; FG takes it from
  the sky (C59/C84). Measured: the console goes 67 -> 115 with `--no-shadows`
  because nothing else lights it indoors.
- The red plastic sub-panel right of the instrument panel renders violet
  (flat 135,69,140). It is a `<material>` question, to be measured mesh by mesh
  with `--probe-objects`.

## 4. Part browser

`--only`/`--only-object` work for a known suspect; with ~2,750 meshes a browser
is needed (JSON index + local page + thumbnails). See `docs/debug-parts.md`.

## 3. Nasal: what the G91 still needs (measured 2026-11-20)

Four script errors remain on load (`Nasal: 22 script eseguiti, 4 errori`):

| where | message | cause |
|---|---|---|
| `tacan_nav_arn_21.nas:12,25` | `getValue` on `nil` | `props.globals.getNode(path, 0)` returns `nil` for a missing node |
| `string.nas:498` (fgdata) | `getBoolValue` on `nil` | the `initial` call of `setlistener` passes `nil` |
| `phi.nas:573` | nil in numeric context | the PHI properties the FDM has not published (see §4) |
| `LEMIR14.nas:223`, `load_modules.nas:142`, `SFOM_83A_01.nas:37`, `tyresmoke.nas:3` | `undefined symbol: DelayTime` / `modules`, `No such member: dump`, `tyresmoke_system` not a hash | fgdata/aircraft helpers the host does not provide yet |

Two of them are a divergence from FlightGear and the fix is known:
`props.Node` in FG wraps a possibly **null** `SGPropertyNode*`, so
`getNode("missing", 0)` yields a handle whose reads are `nil`/0
(`Scripting/nasal-props.cxx`, `f_getNode` → `propNodeGhostCreate(…, NULL)`), and
`setlistener(path, cb, initial=1)` calls `cb` with the node
(`Nasal/props.nas`: `props.globals.getNode(path, 1)`).

**Blocker found while implementing them**: as soon as those callbacks succeed,
the run hangs inside `set_livery.nas:783` → `getActiveData()` → `createCanvas()`
(traced with a per-callback trace: 24 callbacks fired, the last one starts
`set_livery.nas:783`, nothing after). With the current behaviour the same
listener raises earlier and the run finishes, which is why the gap never showed.
So: fix the two, then find what the livery chain waits for — most likely the
canvas emulation answering a property the script polls, or a `while` on a value
the host never sets.

Until then the G91 keeps its animation tree with 4 script errors, and the
stand-alone FDM cannot start from its scripts (§4).

## 4. Stand-alone FDM and the cockpit: the switches need JSBSim

The cockpit is not a local state machine: a `<pick>` writes a **command**
(`…/sw-pneu-elect-set`) and JSBSim's systems compute both the effect and the
**position** the knob is drawn at (`…/sw-pneu-elect-position`). Verified today
through the viewer's control socket (`--api-port`):

```
get  fdm/jsbsim/systems/gauges/pneumatic/AAU-37A/sw-pneu-elect-set   -> 0
run  property-toggle property=<the same path>                        -> ok
get  …/sw-pneu-elect-set                                             -> 1
get  …/sw-pneu-elect-position                                        -> (nothing: no FDM)
```

So the click path is fine and the tree does change; what is missing is the
physics. Without it a switch writes a property nobody reads, and the knob of the
animation keeps its position — a cockpit that looks broken. `interact::Runner`
now says that once per session instead of staying silent.

The reason there is no FDM on the G91: its model reads properties only
FlightGear's Nasal creates (§3), and the learning loop that seeds them cannot
discover the offender any more (JSBSim aborts inside a `<script>` `<set>`
without naming it). What did improve: the model's own `<output>` blocks (logging
lists with those properties, plus a malformed `route[` path) used to abort the
FDM *while loading the model* and are now dropped from the cache copy, and a
stalled learning loop ends with a diagnosis in ~5 s instead of ~95 s.

Two ways forward, and they are exclusive until §3 is done:

1. **FlightGear's own JSBSim** (`--fg` with FG running): the aircraft behaves
   exactly as in FG, because *that* is FG. Start it from the launcher; the
   renderer reads the state through the property mirror and `POST /run.cgi`.
   Two things the launcher has to get right, both fixed: the aircraft's own
   `Aircraft/<folder>/…` paths are resolved by FG against **fgdata**, so an
   aircraft kept outside it is linked in as `$FG_ROOT/Aircraft/<folder>` — the
   folder name its data uses (`G91-R1B_HD`, even when the folder on disk is
   `G91-R1B_HD-backup`); and `--aircraft-dir` cannot replace that link, because
   with it FG loads the set file and then resolves `Aircraft/…` into a folder
   that does not exist (`Cannot open file Aircraft/G91-R1B_HD/Nasal/fgcamera/…`,
   FG exits ~3 s later).
2. **Finish §3** (the four Nasal gaps and the livery/canvas hang): the aircraft's
   scripts then create the properties the FDM waits for, and `--jsbsim` can run
   the model on its own.

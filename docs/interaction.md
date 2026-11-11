# Cockpit interaction: clicks, knobs, sliders

How FlightGear turns a mouse click on a 3D object into a command, and how the
renderer will do the same. Reference: `simgear/scene/model/SGPickAnimation.cxx`
(`SGPickAnimation`, `SGKnobAnimation`, `SGSliderAnimation`).

## The FG mechanism (from the source)

A `<pick>` is an animation whose "geometry" is a set of **object names**: FG
attaches an `SGPickCallback` to those objects, so an intersection test on them
is what the mouse hits.

```xml
<animation>
    <type>pick</type>
    <visible>true</visible>                 <!-- default true: pick active -->
    <object-name>sw_south (Meshed)</object-name>
    <action>
        <button>0</button>                  <!-- 0 left, 1 middle, 2 right -->
        <repeatable>false</repeatable>      <!-- true: fire while held -->
        <interval-sec>0.5</interval-sec>    <!-- repeat period (default 0.1) -->
        <binding>                           <!-- same <binding> as the menus -->
            <command>property-assign</command>
            <property>fdm/jsbsim/systems/manual-switches/cockpit/sw-canopy-trigger</property>
            <value>-1</value>
        </binding>
    </action>
</animation>
```

Facts that matter for us:

1. **No new command language.** A pick's `<binding>` is exactly the `<binding>`
   used by menus and dialogs: `<command>` + arguments. We already parse and
   execute those (`fg-assets/src/menu.rs`, `commands.rs`), including `nasal`.
2. **The binding writes a property**, and for JSBSim-driven systems the property
   lives under `/fdm/jsbsim/...`: that is the whole "connection" between the
   cockpit object and the simulation. Nothing else is needed - no per-aircraft
   Rust code.
3. `_condition` (a `<condition>` inside the pick) gates the action, `_bindingsUp`
   fire on release, `_hover` bindings fire on hover with `x`/`y` parameters, and
   `<cursor>` sets the mouse cursor.
4. `SGKnobAnimation` (a `SGPickAnimation` subclass) turns **drag** into property
   deltas: 5 px dead zone, horizontal by default (`<drag-direction>` can switch
   to vertical), one step per pixel past `dragScale`, wheel up/down = +/-,
   `shift` selects a second binding list, and clicks without dragging fire once
   on release. The *visual* rotation of the knob is an ordinary
   `<rotate>`/`<spin>` on the same property - which we already evaluate.
5. `SGSliderAnimation` is the same idea for a linear travel.

## What the renderer needs (three layers)

| layer | state | where |
|---|---|---|
| **data** | done: `<pick>` parsed (`Pick`/`PickAction`), inherited from container XMLs, `--dump-picks` lists object, button, repeat, mesh range and bindings | `fg-assets/src/anim.rs`, `fg-assets/src/live.rs` |
| **picking** | done: ray from the camera through the pixel, AABB then triangles, nearest hit wins, only the meshes a pick's file covers | `fgviewer/src/pick.rs` |
| **selection + execution** | done: FG's "first pick on the node path that accepts the button", condition and `<visible>` respected, bindings run with the Nasal runtime; a property under `/fdm/jsbsim/**` is also sent to the FDM socket (`set <path-without-prefix> <value>`) | `fgviewer/src/interact.rs` |
| **drag** (knobs, sliders) | done: click on release, one step per `<drag-scale-px>` pixels, dead zone, shift list, wheel, repeats, `<release>`/`<hovered>`, cursor | `fgviewer/src/interact.rs` |

### The container-XML bug (fixed in C101)

`sw_generator.xml` (and most switch files) contains **only** `<model>` children
plus `<animation>`s, with no `<path>` of its own. Our loader applies a file's
animations only when it also loads an `.ac` (`load_reference`, `.ac` branch), so
a container's `<animation>`s - `<pick>` included - are **dropped**:

```
PICK 0 <pick> animations, 0 actions ...      # G91, before the fix
```

FG does not have this problem: an `SGPickAnimation` lives on the *node group* of
the animation and matches object names anywhere in its subtree. Fixed by
`Animations::with_inherited`: the parent's ops travel down with each file's own,
and picks are collected once per file. `--dump-picks` on the G91 now reports
**136 animations / 136 actions** (was 0), with these verbs: `property-toggle`
104, `property-assign` 26, `property-cycle` 4, `nasal` 2 - all supported by
`commands.rs` (`property-cycle` was added with FG's semantics).

### Which pick fires: the mesh range (C102)

A `<pick>` is attached to the *node group* created by its animation, so it only
sees the objects of **its own subtree**. Names are not unique: the G91 has five
different switches called `sw_south (Meshed)`, in five files, doing five
different things (battery bus, canopy, servo, the two inverters). Matching by
name alone would let a click on one fire another's binding.

So every pick now carries the **mesh range** of the file it was parsed from
(`PickScope { first, end, pick }`, filled while the loader walks that subtree),
and `Picker::build` only resolves names inside it:

```
sw_south   meshes=775..783  -> property-toggle(.../sw-bus0-bus1-battery)
sw_south   meshes=792..792  -> property-assign(.../sw-internal-power-generator-trigger = -1)
sw_south   meshes=792..792  -> property-toggle(.../electric/bus[2]/primary-inverter/sw)
sw_south   meshes=798..804  -> property-assign(.../sw-canopy-trigger = -1)
sw_south   meshes=835..835  -> property-toggle(.../sw-elevator-servo-togle)
```

Several picks can still cover the same mesh (an object plus a container around
it). FG walks the node path from the leaf up and the **first callback that
accepts the button** wins (`FGMouseInput::ActivePickCallbacks::init`, and
`FGRenderer::pick` collects every callback along the path). We approximate the
graph depth with the load order - containers are collected before their
children, so the list is walked backwards - and respect `<visible>`, the
`<condition>` and the `<button>` of each `<action>`.

### The ray: unproject the matrix, do not rebuild the basis (C102)

The first version built the ray from `camera.forward/right/up` and the fov. It
looked right and hit nothing: `look_at_mat4` **orthonormalises** the basis
(`right = forward × up`, then `up = right × forward`), so a camera whose `up` is
not exactly perpendicular to `forward` - any view pitched away from the horizon,
e.g. `--view 0 --look-pitch=-35` - puts the ray ~3° off. At 0.8 m that is 2 cm:
the click went through, next to a 16 mm switch. `pick::ray` now unprojects the
same `view_proj` the GPU used, so the ray passes through the pixel by
construction.

## Acceptance criteria

1. ~~`--dump-picks` on the G91 lists the switches with their bindings~~ (done:
   136 animations, 136 actions, with the mesh range of each).
2. ~~Clicking a switch in the cockpit sets its `/fdm/jsbsim/**` property in the
   live tree **and** in JSBSim (`get` confirms), and the switch moves.~~
   Measured on the G91 (900x600, `--view 0 --look-pitch=-35`):

   | pixel | switch (mesh) | binding | JSBSim | meshes moved |
   |---|---|---|---|---|
   | 592,410 | `sw_south` (782) | `property-toggle(.../sw-bus0-bus1-battery)` | `= 1`, confirmed | 4 |
   | 247,448 | `sw_south` (803) | `property-assign(.../sw-canopy-trigger = -1)` | sent | 4 |

   The two pixels are two *different* switches with the same name - the mesh
   range decides which binding runs.
3. A knob drag writes the property with FG's step (`dragScale`, shift list) and
   the knob turns by the same value. **Not done** (see `backlog.md`).
4. No per-aircraft code: everything comes from the aircraft's XML files. **Yes**:
   the picker, the selection rule and the bindings are FG's own data.

## Benches

```bash
# what is clickable, with the mesh range and the binding
./target/release/fgviewer --aircraft $HOME/fgfs-airplane/G91-R1B_HD/Models/G91-R1B.xml \
  --aircraft-root $HOME/fgfs-airplane/G91-R1B_HD --dump-picks

# the whole click path offscreen, with the FDM: value, JSBSim read-back, meshes moved
./target/release/fgviewer --aircraft $HOME/fgfs-airplane/G91-R1B_HD/Models/G91-R1B.xml \
  --aircraft-root $HOME/fgfs-airplane/G91-R1B_HD --obj /tmp/fgviewer-test-lowi.obj \
  --at 47.25883477,11.330976,584.56,80 --view 0 --look-pitch=-35 \
  --pick-at 592,410 --jsbsim --fdm-port 5610 --ctrl-port 5611 \
  --out /tmp/pick.png --width 900 --height 600

# which pixel is which object (to find the coordinates of a switch)
... --probe-objects --probe-find sw_south
```

In the window, a **left click** goes to the cockpit first: if a `<pick>` is under
the cursor the switch is operated and the camera does not start dragging;
otherwise the left button orbits/drags as before. The click ray uses the camera
of the frame that was actually drawn (`WindowState::last_camera`), and with
`--jsbsim` the `/fdm/jsbsim/**` value is handed to the FDM thread over a channel
(one `set` per queued click).

## Why the control did not move (C102, reported from the window)

A switch is drawn at a property the **physics** computes, not at the one the
click writes. `sw_battery.xml`:

```xml
<pick>   <object-name>sw_south (Meshed)</object-name>
         <binding><command>property-toggle</command>
           <property>fdm/jsbsim/systems/manual-switches/cockpit/sw-bus0-bus1-battery</property>
         </binding></pick>
<rotate> <object-name>pin (Meshed)</object-name>     <!-- a different object -->
         <property>fdm/jsbsim/systems/manual-switches/cockpit/sw-bus0-bus1-battery-pos</property>
</rotate>
```

`-battery` is an **input** JSBSim consumes, `-battery-pos` is a lag filter it
writes back, and that is what rotates the pin. Three cases:

| physics engine | what the click does |
|---|---|
| FlightGear | the binding is **replayed** there with `POST /run.cgi?value=<command>` + `{"children":[{"name":…,"value":…}]}` (`FgClient::run_command`); FG runs it, JSBSim moves, the mirror brings the position back. A local write alone would be undone by the next snapshot |
| stand-alone JSBSim (`--jsbsim`) | the input goes to the control socket **and** the properties the clicked XML subtree reads are asked back (`Op::property_paths` / `LiveModel::animated_paths_in_range`, served before the background round robin) |
| none | the control cannot move, and the log says so: `«sw_south» is drawn from …-battery-pos, which only a physics engine computes: run with --jsbsim or with FlightGear` |

The FDM control channel answers one request at a time; an unanswered request now
expires after 250 ms instead of blocking the pipeline forever (that is why the
read-back was never issued at first).

## Benches with real mouse events, no mouse

```bash
# a click (press + release), a drag, a wheel turn: --click-at X,Y[,DX,DY[,BUTTON]]
WINDOW=1 EXTRA="--jsbsim --view 0 --look-pitch=-35 --click-at 651,451" ./g91.sh
#   press: «sw_south (Meshed)» button 0 -> Pick { pick: 24, .. }
#   FDM set systems/manual-switches/cockpit/sw-bus0-bus1-battery = 1 (cockpit click)
#   FDM: systems/manual-switches/cockpit/sw-bus0-bus1-battery-pos = 0.735384 (click read-back)

# drag a knob 40 px to the right: four steps of 10 px
WINDOW=1 EXTRA="--jsbsim --view 0 --look-pitch=-35 --click-at 519,361,40,0" ./g91.sh
#   knob: «knob_002 (Meshed)» (knob #7) increase
#   FDM set systems/gauges/PHI/indicator/var-deg = 1 .. = 4 (cockpit click)

# wheel up on the same knob: --click-at 519,361,0,0,3
```

`--look-yaw/--look-pitch` also set the window's **initial** view (a cockpit panel
is below the horizon; without it the switches are simply not on screen).

## Knobs and sliders (C103)

SimGear uses one callback for both (`KnobSliderPickCallback`); the animation type
only decides the visual part, which our `<rotate>`/`<spin>` already evaluates.
The rules implemented, from `SGPickAnimation.cxx`:

| behaviour | rule |
|---|---|
| buttons | 0 / wheel up (3) increase, 1 / wheel down (4) decrease, Alt+left = middle |
| click | press and release **without** dragging fires once, **on release** |
| drag | one step every `<drag-scale-px>` px (default 10), 5 px dead zone, anchor reset per step, direction horizontal unless `<drag-direction>vertical</drag-direction>` |
| `<action>` | fired with a **transient offset ±1**: `property-adjust` moves by `factor` (0.01 on the G91 gauges) |
| `<shift-*>` | replaces the list; without it the normal list is repeated `<shift-repeat>` times (default 10) |
| held | repeats every `<interval-sec>` (default 0.1), first repeat after ~2 intervals |
| wheel | a turn is button 3/4 press+release: one step, no camera zoom |
| `<hovered>` | fired with `x`/`y` window coordinates; `<cursor>` or `drag-horizontal`/`drag-vertical` |
| release | `<release>` for a knob, `<mod-up>` for a pick |

**`property-adjust` had to be rewritten**: FG computes `amount = <step>` or
`factor * offset` (the transient one), then applies `<mask>`
(all/integer/decimal) and clamps or wraps with `min`/`max`/`wrap`/`resolution`.
Ours used a `step` defaulting to `1` and ignored the rest, so every knob (and
every menu binding using `factor`) moved 100× too far and never clamped.

Measured on the G91 (`--jsbsim`, window): a click on `knob_002` sends
`…/indicator/var-deg = 1` (offset +1 × factor 1, confirmed by JSBSim); a 40 px
drag sends 1,2,3,4 (10 px per step) and the release after a drag adds nothing.

## Reaction time (C104)

A click must be visible within a frame or two. The physics link used to read one
`/fdm/jsbsim/**` property per JSBSim tick (8.3 ms) and only when a state packet
arrived: 48 properties per ~0.8 s, i.e. **every drawn value at ~1.2 Hz** - that is
what made the cockpit feel slow, not the process boundary.

Rules now, and the measurements:

| rule | why |
|---|---|
| batched reads (`Jsbsim::request_batch`, all properties in one write, answers matched **by path**) | JSBSim drains its whole input buffer in one tick: 100 properties answered 10.5 ms after the batch |
| JSBSim **streams** every animated property as one CSV datagram per step (`<output type="SOCKET" protocol="UDP">`), the bridge puts it in `/fdm/jsbsim/**` | **286** properties refreshed at **256 Hz** (measured: `256 stream samples/s`, 276 values, `0 batches/s` - no polling at all) |
| the published set is `animation_paths() ∪ condition_paths()`, not just the `<condition>` ones | a `<translate>`/`<rotate>` driven by JSBSim used to stay at its default (the "objects stutter" report) |
| the channel is **split by measured rate of change** (`fg-sim/src/rates.rs`): fast at `--fdm-rate`, medium 48 Hz, slow 8 Hz, with a name-based floor | 14/188/74 properties for the parked G91; 13,200 values/s instead of 73,216 (5.5× less) with the same smoothness where it matters |
| `set_nowait`: a click never waits for `set successful` | the ack arrives one tick later; the effect is confirmed by the read-back anyway |
| `interact::FgReplay`: FlightGear bindings are posted from their own thread | no HTTP round trip in the frame |
| the bridge logs `FDM: N values published, X batches/s` | a regression is visible without a profiler |

End to end, `--jsbsim`: click → physics ≤ 3.9 ms (256 Hz), drawn value → frame
≤ 16.7 ms: **≈ 25 ms** (was ~1 s). ADR:
[`adr/0002-physics-in-process.md`](adr/0002-physics-in-process.md).

## Actuator loop: write, hold, confirm (C108)

A knob is drawn at the property the drag writes. Two things broke it: JSBSim's CSV
stream **drops** the properties it cannot resolve and labels the columns with the
last path element (so mapping by position shifted every value after a missing
property), and the stream still carried the pre-set value for a frame or two, so
the control flickered between our value and the old one.

| rule | why |
|---|---|
| `align_labels` aligns JSBSim's labels with the requested paths in order | missing properties are skipped exactly instead of shifting the rest |
| a written `/fdm/jsbsim/**` value is put in the snapshot and **held** until the stream confirms it (or 200 ms) | sample-and-hold: the loop is motor + position sensor, not two writers |
| the newest datagram per stream wins | a stall must not replay seconds of backlog |
| one warning when a stream's width does not match | a silent shift is worse than a frozen value |

Measured: `var-deg = 4` written by a drag, `confirmed after 19 ms`, no flicker.

**Ten rate levels** (C109) replace the three classes: 256/192/128/96/64/48/32/24/
16/8 Hz, chosen by the measured relative derivative with a name-based floor
(surfaces 0, flight data 96 Hz, canopy 64, gauges 48, switches 8). `--fdm-rate`
scales the ladder. Ports follow the level index; the cache is version 2.

**The linear component** (C109): the displayed value is passed through a first
order (PT1) filter at the frame rate, `tau = 0.5 / stream_rate`, so a needle sent
at 48 or 8 Hz becomes a ramp instead of a step. Two guards: a jump larger than 5%
of the value (a command) is passed through instantly, and `tau` below 1.5 frames
is the identity. The physics is never filtered.

## Not done (see `backlog.md`)

- knobs and sliders (`SGKnobAnimation`, `SGSliderAnimation`): drag, `dragScale`,
  shift list, wheel;
- release (`<binding>` outside `<action>`), `_bindingsUp`/`<hovered>` and
  `<repeatable>`/`<interval-sec>` while the button is held;
- with FlightGear as the physics engine the mirror websocket is **read-only**:
  a click changes our tree and the value is logged as not sent, until the write
  path to FG's `/fdm/jsbsim/**` exists (`fg-panels` already has this via
  `/run.cgi`, not yet in the viewer).

# Backlog (open, measured, waiting for a decision)

Items are kept here so they do not get lost; each one already has a measurement
or a diagnosis behind it.

## Stato a fine sessione (2026-11-20)

**Fatto e verificato** (dettagli nei commit e in `docs/nasal-rust.md`):

- struttura: `fg-sim` spezzato per meccanismo, porta `live::SimLink` (processo
  JSBSim / mirror / httpd / fake), loop di politica fuori dal viewer; ADR 0004,
  0005, 0006; `check-size`/`check-layers`/`check-all` come cancelli;
- Nasal: corpus differenziale **17/17** contro l'oracolo C, **510/511** `.nas`
  reali, locali in **slot**, namespace come **vista hash**, `bits`/`open`/`read`,
  `io.stat` col layout di FG, `setlistener(initial)` **sincrona**,
  `getChild(nome,0)`, `~=` su vettori, core di fgdata a **47 moduli / 110
  listener / 3 028 proprietà**;
- prestazioni Nasal: 2,0–4,3× → **1,5–3,1×** il C (misurate da
  `scripts/nasal-bench.sh`), con il dirupo dei 2 000 globali (13,6× → 0,8×)
  trovato da un caso sintetico.

**In sospeso, in ordine di valore** (ognuno ha la sua evidenza sotto):

| # | punto | dove |
|---|---|---|
| 1 | **regola dell'include**: le definizioni del file incluso appartengono al **modulo che include** (non al "chiamante generico": quella variante ombreggia `string` e rompe `std`). Da verificare con l'oracolo su un file incluso con un `var`, poi `std.Hash` | §3.0 |
| 2 | **proprietà lato motore** che FG ha all'avvio e noi no (`controls.nas`, `hdr.nas`: «nil in numeric context») — è la lista che sblocca `view`/`dynamic_view` | §3 (nuovo) |
| 3 | `route_manager.nas`: `registerFlightPlanDelegate` è API **C++** di FG (flight-plan), fuori dal perimetro dell'interprete | §3 |
| 4 | accendere `--nasal-core` di default, **criterio**: 0 errori dei moduli e G91 a 0 callback fallite | §3 |
| 5 | **menù** (`fg-menu` + `fg-command`): con il core acceso, `/sim/menubar` materializzato da fgdata, confronto uno-a-uno col dump di FG | ADR 0005 (M3) |
| 6 | **router proprietà ↔ FDM** (ADR 0005 M4) e una sola rappresentazione per il renderer (M5) | ADR 0004/0005 |
| 7 | `parser.rs` sopra le 1 000 righe: spezzare statement/espressioni | ADR 0005 §Progress |

### Cache: cosa azzerare, e quando

Sei cache nascondono sei classi di regressione. `./scripts/reset-cache.sh`
(elenca cosa c'è; `--all` **sposta** in `/tmp/fg-cache-<data>`, non cancella):

| cache | dimensione tipica | va azzerata quando |
|---|---|---|
| `~/.cache/fg-renderer/jsbsim/` (`*.seed`, `*-classes.json`, `*-unrunnable.txt`) | 92 MB | cambi il livello delle proprietà, la lista `<output>` o i seed. **`*-unrunnable.txt` per primo**: un verdetto negativo in cache nasconde un modello che ora partirebbe |
| `assets/cache/livery/` | 33 MB | tocchi la regia Nasal di livrea/Canvas o i materiali |
| `assets/cache/thumbs/` | 3,7 MB | cambi il browser dei pezzi |
| `~/.fgfs/aircraft-data/*.xml` | 24 KB | provi `--nasal-core`: `fgdata/Nasal/aircraft.nas` **scrive** qui ogni 60 s. Per un test: `FG_HOME=/tmp/fg-home` (nuovo, ora rispettato da `load_core`) |
| `/tmp/fgviewer-test-lowi.obj` | 1,7 MB | cambi il decoder o il tile (test.sh lo rigenera da solo) |
| `scripts/size-baseline.txt` · `scripts/scene-baseline.txt` | — | **non sono cache di dati**: sono ratchet. Si abbassano quando si spezza un file; si alzano di un importo esatto e registrato in ADR |

Regola d'oro per un A/B: **tutte** le cache nello stesso stato
(`./scripts/reset-cache.sh --all`), altrimenti si confrontano due
configurazioni, non due versioni.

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

**Fatto 2026-11-20** — le due divergenze non erano quelle che credevamo:

- `getNode("missing", 0)` **non** è un handle nullo: `nasal-props.cxx:37` fa
  `if (!ghost) return naNil();`. La teoria dell'handle era sbagliata, e
  implementarla faceva girare all'infinito il ciclo `while` di `set_livery.nas`
  (che termina su `!= nil`). Il test `a_missing_node_is_nil_not_a_handle` la
  fissa; la regola è in `docs/property-tree.md` §2.b;
- il vero guasto era l'**ordine**: gli script giravano su 954 proprietà, prima
  che l'FDM dichiarasse le sue 1 855. `fg_init.cxx` dice
  "Initialize the Nasal interpreter. Do this last"; ora anche noi. Insieme al
  `setlistener` pubblico (che non creava il nodo per la chiamata `initial`, a
  differenza del gemello `_setlistener`), le callback fallite sono passate da
  **8 a 1**.

### 2026-11-20 (seconda parte): il core Nasal di fgdata

`--nasal-core` (fgdata `props/globals/std/io/debug/modules/geo/view/…`) è
implementato meglio e **misurabile**: 57 listener (vs 32), 2 954 proprietà (vs
2 779), `values`/`stat`/`aircraft` risolti. Le cinque regole di bootstrap
scoperte e applicate sono in `docs/nasal-rust.md` §2.d. Restano, in ordine:

0. **`io.include`: chi possiede i `var` del file incluso** — **risolto per metà,
   con la risposta empirica.** A/B fatto due volte
   (`FG_NASAL_INCLUDE_NS=caller|module`, oggi rimosso): `module` 47 moduli/7
   errori, `caller` 46/8. La diagnostica nuova («No such member: X (hash with N
   members: …)») ha dato la causa esatta: in modalità `caller` la parola
   `string` dentro `io.include` è un hash con **2 membri `parents,new`** — il
   `string` *parziale* che `fgdata/Nasal/std/string.nas:109` definisce
   (`var string = {parents: [String]}`). Cioè: eseguire l'incluso nel namespace
   del chiamante fa atterrare anche un **`string` che ombreggia il modulo C**, e
   `io.include` (`io.nas:69`, `string.normpath`) usa il modulo C. Il default
   resta `module`; la strada per `std.Hash` è quindi far vedere a `io.include`
   il modulo `string` del C esplicitamente (o far sì che `std/string.nas`
   definisca il suo `string` altrove), non cambiare il namespace dell'include;
1. **`caller()` deve dare il namespace del chiamante** — è il vero ostacolo:
   in FG un frame *è* un hash (`lib.c`, `f_caller` → `frame->locals`) e
   `io.nas:78` fa `contains(caller()[0], module)` per non ricaricare un modulo.
   Serve un ADR: frame come vista hash (modello FG, sblocca anche `closure`,
   `debug.local`, `bind`) oppure hash di copia in sola lettura;
2. **`foreach enumeration of non-vector`** in `modules.nas:346` e **`No such
   member: list`** in `view.nas:593`: cascate dello stesso punto (namespace del
   chiamante) più `values()`/`sort` su un `me.data` che non è un vettore;
3. **`non-scalar in string context`**, **`nil used in numeric context`** e
   **`bad argument to props function (_getValue)`** nelle callback
   (`<set-script>` del G91): ora la catena `called from:` dice dove, e vanno
   distinte in "script difettoso" e "valore mancante" con l'oracolo.

Fatti nella seconda passata (2026-11-20): namespace condiviso di `globals`,
riuso dell'hash dei moduli C (`math.round`), `call(f, vettore, me, ns)` come
`lib.c`, `stat`/`readln` globali, via lo stub `aircraft`, `setlistener` su nodo,
`Node._g`, `/sim/fg-root`/`/sim/fg-home`, attribuzione del file negli errori
dentro una funzione, e la rimozione della doppia lista dei nomi builtin.

Quando quei tre sono chiusi, `--nasal-core` diventa il default (criterio: 0
errori del core, G91 a 0 callback fallite) e i menù possono leggere
`/sim/menubar` materializzato da fgdata invece che dal nostro `menu.rs`.

Restano i **4 errori di caricamento**, che sono veri buchi nelle librerie Nasal
di FG, non nell'albero:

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

**Confirmed again 2026-11-20**: the verdict is cached per model path
(`~/.cache/fg-renderer/jsbsim/<aircraft>-<fdm_port>-<hash>-unrunnable.txt`, dated
11:00), so `--jsbsim` refuses the G91 without even launching JSBSim. The headless
gate `--fdm-seconds` now runs the **real** link and loop (the same code path as
the window, `fgviewer/src/probe.rs`), so as soon as this section is fixed that
command is the check to run.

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

### 2026-11-20: the blocker was ours, and the FDM now runs

Measured by splitting JSBSim's three error families over every cached log
(`~/.cache/fg-renderer/jsbsim/*/jsbsim.log`), then checking each name against the
aircraft's own XML:

| family | count | meaning |
|---|---|---|
| `No node found for …` | 77 | the property is resolved **and does not exist** |
| `The property … does not exist` | 2 | `FGPropertyValue::GetValue()` (`/instrumentation/tacan/in-range`, `/sim/G91/accessories/standIlluminators/intensity`) |
| `No property by the name … has been defined` | 75 | **our `<output>` list** asked for it |

Of the 77, **58 appear nowhere** in `G91-R1B-JSBSim.xml` or its `Systems/*.xml`:
they are nodes the aircraft's *scripts* create (`props.globals.initNode` in
`Nasal/load_modules.nas`, the PHI/autopilot/gauges namespaces) — paths we had
collected from the animations and from `nasal_fdm_reads` and then asked JSBSim to
stream. JSBSim validates `<output>` **while loading the model**, before any
`--property` seed exists, so one such name aborted the whole FDM; the seed loop
then chased a property the model never wanted. Eight more
(`propulsion/engine[1..4]/n1|n2`) are our `engine_count` over-request: the G91 has
one turbine and four **JATO rockets**, which have no spool.

First fix, 2026-11-20: `fg_sim::jsbsim::keep_declared` filtered the list against
`declared_properties` before it became an `<output>` (the G91 then started on the
first try: `517 properties asked; 382 are declared; 362 props on 5513`).

### 2026-11-20 (later): that filter was too wide, and it stopped the engine start

`keep_declared` answers "does the **model XML** declare it?", which is not "does
JSBSim have it". JSBSim also **computes** properties the aircraft never declares,
and the G91's start machine reads them:

```
engine_starter.nas:700  Runtime error: nil used in numeric context   (the timer callback)
   reads fdm/jsbsim/propulsion/engine[0]/n1|n2, missing from the tree
```

Measured with a throwaway JSBSim run (same model, ports shifted, the candidates
injected into one `<output>`): `propulsion/engine[0]/n1|n2`, `gear/wow`,
`position/h-sl-ft`, `inertia/weight-lbs`, `fcs/pitch-deg` **are** FDM properties
and are **not** declared; `propulsion/engine[1..4]/n1` (the JATO rockets) do not
exist. The same run showed the other half of the story: an `<output>` name JSBSim
cannot resolve is **not** fatal — it prints `No property by the name … has been
defined. This property will not be logged` and drops the column (`FGNetFDM`/`FGPropertyValue` reads are the fatal
ones), and `fg_sim::jsbsim::stream::align_labels` (JS-04) already realigns what
arrives by label.

Fix (C158): the only paths kept out of the `<output>` list are the nodes the
aircraft's **scripts create themselves** (`props.globals.initNode("fdm/jsbsim/…")`,
184 of them on the G91) plus `/gui/…`. Everything else is asked of the FDM and
JSBSim drops what it does not have; the seed loop ignores the names we asked to
stream (`without_our_outputs`), so it stops learning its own requests.

```
FDM: 516 properties asked (57 of them created by the scripts)
FDM: 1 CSV stream(s), fastest 256 Hz: 432 props on 5513
```

Two fragments of Nasal concatenation (`"systems/gauges/PHI/convergency/route-" ~ i`,
`"…/radio/com1/chann/data["`) had to be rejected by the scanner: JSBSim parses an
`<output>` name with its own node-path reader and **throws** on an unterminated
index — `FATAL ERROR: JSBSim terminated with an unknown exception` at load, which
is how this was found.

Result, measured on the G91 at LOWI (2026-11-20), the aircraft's own start
procedure driven from its dialog (`Dialogs/G91-Engine.xml` → *Engine auto start*,
`/api/dialog/invoke` on the live viewer):

| t | `autostart-message` | n1 | n2 | thrust |
|---|---|---|---|---|
| 0 s | `#2 -> set electric primary panel` | 0 | 0 | 0 |
| 30 s | `#9 -> push ignition` | 6.1 | — | — |
| 55 s | `#11 -> stop fuel booster` | 40 | 45 | 178 lb |

The engine *runs*: the phases walk from 0 to 12 with the timer (0.1 s) the
aircraft arms from its own `setlistener`. It stopped there because phase 12 waits
for the inverters (`inv-primary/V`, `inv-secondary/V` > 100), which is how the
next two bugs came out.

### 2026-11-20 (third pass): the commands on a published node were dropped

Phase 12 closes two switches (`bus[2]/primary-inverter/sw`,
`bus[1]/secondary-inverter/sw`) with `setprop("/fdm/jsbsim/…")`. Those paths
**are declared by the model**, so the FDM streams them as telemetry — and the
Nasal→FDM bridge skipped exactly the paths the FDM publishes ("it would be a
rimbalzo"). The write went nowhere, the stream immediately put back `0`, and the
inverter voltage could not move.

Fix (C159): the bridge asks which paths the aircraft's scripts **write**
(`fdm_paths::nasal_fdm_written`, 272 on the G91) and lets those through even when
they are published (`forwarded_writes`); the rimbalzo rule stays for everything
else.

With that, the switch reached JSBSim — and the voltage *still* stayed 0, because
of a second, worse bug: `nasal_fdm_reads` scanned the bare `fdm/jsbsim/` literal,
so it collected reads **and** commands, and then truncated the list at **256**.
The tail was cut, and `systems/electric/inv-primary/V` was in the tail: the value
the procedure was waiting for was never streamed. Now the scan takes
`getprop("fdm/jsbsim/…")` and `getNode("fdm/jsbsim/…")` only (512 each), and the
commands are a separate list — 429 properties measured, against 362 before.

The stale rate-class cache hid it for one run (`covers()` compares the *whole*
list, so a changed list re-learns; the old cache had exactly the same length).

Result (same procedure, same place, 2026-11-20):

```
 35s  #11 -> set left starter panel          n1 40
 40s  #12 -> set electric - secondary        invP 76.5  ->  invS 28.2
 45s  #13 -> set electric - secondary        invP 111.8 ->  invS 107.9
 50s  #135 -> Close the canopy
 60s  #15 -> waiting for canopy closed
 65s  #100 -> terminate the start procedure
```

End state, read from the live tree: `autostart-activate = 0`,
`autostart-activate-stop = 1`, `autostart-status-is-ok = 1` (the aircraft's own
check: n1/n2 ≥ 0.38), canopy `position = 0` (closed), engine at n1 40 / n2 45 and
178 lb of thrust. **The engine start now runs end to end.**

### 2026-11-20 (fourth pass): a `setprop` is one event, and the camera port is gone

Two leftovers, both in the Nasal engine rather than in the aircraft.

**1. `/engines/engine[i]/*` was never written.** FG's glue copies the engine state
onto that group after every step (`FGJSBsim::Run()`) — the aircraft reads it
*there*. Our mirror only wrote the FDM's own `/engines/…` node (the workaround
for absolute paths inside a model, JS-05) and never the tree, so the group stayed
empty and the ORPHEUS spool-up table and the engine gauges read `nil`. Now one
value does both (`jsbsim::mirror::engine_mirror_value`, one scaling for both
sides): `/engines/engine[0]/n1 = 40`, `n2 = 45`, `thrust_lb = 177.712`,
`fuel-flow_pph = 607.5` (0.1688 pps × 3600), same numbers as
`/fdm/jsbsim/propulsion/engine[0]/…`.

**2. A write made by a timer never woke a listener** (C160). That is why the G91's
own camera automation (`Nasal/AB-camera/ab-camera.nas`) stood still: the
engine-start timer writes `…/to/set-position`, the script has a `setlistener` on
it, and the notification was thrown away. The cause was the command bookkeeping:
`take_written`/`discard_pending_changes` drained the tree's change queue to build
the list of commands for the FDM, and the change — which is also the listener's
event — was gone before `tick` could queue it. In FG a `setprop` is **one** event:
the value is a command *and* the listeners fire.

Fix: `FgNasalHost::notify` keeps the changes that were already recorded as
commands and hands them to the next `tick`. Test:
`a_write_from_a_timer_wakes_the_listener`.

With that, `fgviewer/src/ab_camera.rs` — a Rust port of that script, ~470 lines
plus its own state machine — was **deleted**: it was a per-aircraft shortcut that
*also* starved the script (it consumed `to/set-position` first, so the Nasal
listener never saw a request and every `cameraPlay` tick failed on
`start_wait_time`). The aircraft's own script now drives the camera, exactly as
in FG:

| t | `to/status` | `field-of-view` | `autostart-message` |
|---|---|---|---|
| 0 s | 3 | 24.26 | `#7 -> set throttle` |
| 20 s | 3 | 38.3 | `#10 -> set electric` |
| 45 s | 3 | 56.5 | `#13 -> Close the canopy` |
| 55 s | 3 | 93.0 | `#15 -> waiting for canopy closed` |
| 60 s | 0 | 93.0 | `#100 -> terminate the start procedure` |

The renderer only reads `/sim/current-view/{field-of-view,heading-offset-deg,
pitch-offset-deg,x,y,z-offset-m}`, which is FG's own view contract
(`fg_assets::views::view_adjust`).

### 2026-11-20 (fifth pass): the four `nil` callbacks, one by one (C161)

With the engine starting, the log still had four warnings, all the same shape:
`Runtime error: nil used in numeric context` in an aircraft callback. None of
them was one bug — each was a place where FG hands the script a value we did not.

| script | what it read | why it was `nil` |
|---|---|---|
| `Nasal/Ambient/ambient_data.nas` | `orientation/heading-deg`, `…/pitch-deg` | FG publishes its own state group (`/orientation/*`, `/position/*`, `/velocities/*`) after every step; a stand-alone JSBSim only sends the state packet, so the group existed for the **FG transport only** (`NetFdm::props`) |
| `Nasal/Gauges/accelerometer.nas` | `…/accelerometer/max` | `initNode` did not set a value on a node that **existed without one**; FG's `props.nas` does (`if(prop.getType() != "NONE") …`) |
| `Models/…/PHI/phi.nas` | `systems/autopilot/gui/phi-heading-button-on-off` | the model **declares** it, but `/gui/` declarations were skipped (C152's rule) so it did not exist before the *initial* listeners |
| `Models/…/StandIlluminator.nas` | `geo.elevation()` → `geodinfo()` | `geodinfo` is an FG **global** (`NasalPositioned.cxx`); we did not register it |

Fixes:

1. `SimState::fg_props` (fg-sim): the state, with FG's names, published by the
   loop on every state packet — the FG half of `FGJSBsim::Run()`. `SCRIPT_ROOTS`
   now carries `/orientation`, `/position`, `/velocities`, `/accelerations`.
2. `FgNasalHost`'s `Node.initNode` follows `props.nas`: a typeless existing node
   takes the value, `force` clears first, the default is 0.
3. `declarations::fg_state` seeds the same group **before** the aircraft's scripts
   (the order of `fg_init.cxx`, the same reason as C157). `accelerometer.nas` does
   `setprop(max, getprop("accelerations/pilot-gdamped"))` on its first listener
   run: with `nil` that is `clearValue()` — the node was *erased* right after
   `initNode` had created it.
4. `declared_properties` no longer skips `…/gui/…`: every declaration is numeric
   (`declared_property` returns `f64`), a script's **string** state is never
   declared, so C152's coercion cannot happen — and the model's own flags are
   read at load. The stream filter dropped its `/gui/` blanket rule for the same
   reason (the script's copy still wins in the overlay).
5. `geodinfo` is a registered global; with no terrain query behind the Nasal host
   it answers **nil**, which is FG's own answer before the tile is loaded
   (`get_elevation_m` false). Open: a terrain **port** to answer for real — the
   only caller we ship (`StandIlluminator.addAIObject`) takes its nil branch and
   therefore creates no AI object, which we do not render anyway.

Measured after the five fixes (same run, G91 at LOWI): the engine start completes
(`#100 -> terminate the start procedure`), `/engines/engine[0]/n1 = 40`,
`thrust_lb = 177.712`, `/orientation/heading-deg = 79.999`,
`sim/G91/gauge/accelerometer/max = 1`; the log has **one** warning left,
`StandIlluminator.nas:395: non-scalar in string context (nil)`, from the
`me.pathId ~ "…"` of an illuminator object whose `init` never ran — next item.

### 2026-11-20 (sixth pass): the cockpit's `<condition>`s compared wrong (C165)

Symptom: after the other fixes, whole instrument groups of the central console
were **not loaded** — the J8 among them, and its neighbours. The gates are in the
aircraft's data, one per group:

```xml
<condition><equals>
  <property>sim/G91/liveries/active/advanced_gauges</property>
  <value>0</value>
</equals></condition>
```

`advanced_gauges` is an **int** (the model declares it `type="int"`, and since
C163 a write keeps the node's type), `<value>0</value>` parses as a **float**, and
our `eval` compared the two typed values with Rust's `PartialEq`:
`Int(0) != Float(0.0)`. Both variants of every group were therefore false and the
parts were never loaded — "the instruments are missing", not "hidden".

Fix: `anim::compare` follows SimGear's `doComparison` (`condition.cxx:302`) — the
**property's type** decides and the `<value>` is converted to it (bool → bool,
int → int, float → float, string → string; a missing property is false). Test:
`a_condition_compares_like_simgear_not_like_rust_equality`, on the cockpit's own
XML fragment.

Measured: with the livery back at the aircraft's default (`id = 1`, "PAN R1",
`advanced_gauges = 0`) the J8 and the plain instrument groups load; with
`id = 5` ("Silver R1B", `advanced_gauges = 1`) the advanced ones do. The livery
choice lives in the launcher's property cache: `POST /api/prop/clear` **only with
a `path`** — `{"all": true}` wipes the operator's overrides too (it did).

### What the pilot assistant needs, in order (C164, measured)

The G91's pilot assistant is loaded **on demand** by the aircraft's own module
loader, so the chain has four doors before it can fly anything:

```
menu → sim/G91/menu/command → menu.nas → gui.Dialog.new(G91-Pilot-Assistant.xml)
  → "Set active/idle" (nasal binding: needs `eval` on the control socket)
    → sim/G91/nasal/modules/set-active-autopilot = 1
      → load_modules.nas (1 s timer) → modules.Module.load()
        → io.load_nasal   <- the one missing binding
          → pilot_assistant.nas (take-off needs on-ground > 0, landing needs navdata)
```

`docs/nasal-api.md` holds the inventory: what FG's Nasal API offers (C++ bindings
+ the fgdata library), what we implement, what is vendored, and what is missing
with the cost of each gap. The rule from here on: the list comes from FG's own
sources, and it is implemented as a **batch with a test each** — not one binding
per log line.

No learning-loop round was needed (the 312 defaults were enough). What remains
for the G91 to *fly* is not data but a bridge: the scripts write their commands
into `/fdm/jsbsim/**` **in our tree**, and the child process has its own — today
only cockpit clicks cross (`Command::Set`). See §5.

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
   scripts then *run*, and the FDM already runs — what is left is §5.

## 5. Script writes must reach the FDM (`--jsbsim` mode)

Measured 2026-11-20: the G91's start-up sequence is *its own Nasal* writing
`/fdm/jsbsim/propulsion/engine[0]/set-running`, the switch nodes and the
pilot-assistant values. The bridge that forwards them already existed in
`fgviewer/src/window.rs`; what was missing was an FDM that started at all (§4).

**Done 2026-11-20** — the bridge is now a first-class command of the port:

- `fg_sim::live::Command::Script(Vec<(String, f64)>)`: one batch per frame, so a
  start-up sequence is one log line in the app and none in the link (before, each
  value was a `Set` and printed `FDM set … (cockpit click)`);
- the app drops strings and the values the FDM itself publishes (`scene.fdm_outputs`),
  so nothing is echoed back;
- the link forwards them without click bookkeeping (no sample-and-hold, no
  optimistic value: the FDM publishes the outcome).

Verified in a windowed run (the only mode where the scripts run):

```
FDM: 4 CSV stream(s), fastest 256 Hz: 2 props on 5513, 16 on 5517, 236 on 5518, 108 on 5522
Nasal → FDM: 3 comandi (systems/autopilot/gui/phi-heading…)
```

`grep -c 'cockpit click'` = 0, `grep -ci 'unknown property'` = 0: the paths are
real model properties and the log is clean. The rate split cached by the previous
run is in use (4 streams, from the 362 measured properties).

**Still open** — the *sequence* itself. Flipping the switches is the pilot's job
in FG too, so a headless gate needs the sequence driven: either a scripted
`--pick-at` loop on the battery/generator/starter, or the launcher's panel
(`--api-port` + `POST /api/exec`). Acceptance, once driven:

```
--jsbsim --window (or the launcher) -> battery, generator, starter, throttle
vcas > 30 kt within 20 s, and each switch's `…-position` follows the click
```

Note that `--fdm-seconds` cannot be that gate: the probe runs the physics only,
no Nasal, so on the G91 it will always read `vcas = 0`.

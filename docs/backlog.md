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

Fix (not a workaround): `fg_sim::jsbsim::keep_declared` filters the list against
`declared_properties` before it becomes an `<output>`. Result on the first try,
2026-11-20:

```
FDM: 517 properties asked; 382 are declared by the model, 135 are script-owned
FDM: 1 CSV stream(s), fastest 128 Hz: 362 props on 5513
FDM t= 1.0s lat=47.258835 lon=11.330978 alt=584.6 m agl=1.5 m gear=1.00
```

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

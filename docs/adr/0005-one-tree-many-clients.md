# ADR 0005 — One tree, many clients: property tree as the bus

- Status: **proposed** (M1 and the first fixes are already done, see "State")
- Date: 2026-11-20
- Deciders: FGFS new/ (Rust renderer)
- Related: ADR 0004 (modules and ports), `docs/property-tree.md`,
  `docs/nasal-rust.md`, `docs/interaction.md`, `docs/backlog.md` §3/§4/§5

## Context

FlightGear has **one** property tree and every subsystem is a client of it:
the FDM creates its nodes there, the aircraft's Nasal reads and writes them,
the menubar and the commands act through them, the renderer reads them for the
animations. That is the architecture, and it is why an aircraft can be data.

Our program has the same clients but they are not organised around the tree:

| client | today | problem |
|---|---|---|
| `fg-props` | a faithful `SGPropertyNode` subset | incomplete: attributes are stored, not enforced; no conformance corpus |
| `fg-nasal` | interpreter + **FG bindings inside `fg-assets`** (`nasal_host.rs`, 2.5 k lines) | the loader crate depends on the language and on the tree; the bindings cannot be tested alone |
| menus/commands | `fg-assets/src/menu.rs` reads `menubar.xml` and builds a tree; commands live in `commands.rs` | the menubar is *materialised* differently from FG; `<enabled>`/`<binding>` semantics are partial |
| FDM (JSBSim) | a child process with its **own** tree, bridged by a fixed `<output>` list + `--property` seeds | the list is a guess (135 of 517 paths were ours, `docs/backlog.md` §4); no ownership, no routing |
| renderer | reads a `PropMap` | a second, flat representation of the same thing |

Measured today (G91): 2 779 tree properties at script time, 22 scripts, 4 load
errors, 1 failed callback; FDM 362 streamed properties in 4 rate classes.

## Decision

**The property tree is the bus.** Every other module is a client with a declared
interface and, for write access, a declared **subtree**. Modules never reach into
each other: they read/write properties and call ports.

### 1. Module map and dependencies

```
fg-props        the tree (nodes, types, alias, listeners, changes)   no deps
fg-nasal        the language + `Host` port                            no deps
fg-fgdata       FG's Nasal world: props.Node, globals, io, math,     fg-nasal, fg-props
                timers, stdlib glue, module registry
fg-aircraft     aircraft data: -set/include, animations, livery,     fg-props, fg-fgdata,
                canvas records, models                                fg-scene
fg-menu         menubar XML → items, `<enabled>`, `<binding>`         fg-props, fg-fgdata
fg-command      FG's command set (property-toggle, dialog-show,       fg-props, fg-fgdata,
                nasal, view-*, sim-*), the same names FG uses         fg-menu
fg-sim          sim domain + `SimLink` port + the property **router** fg-props, fg-nasal(no)
fg-render       wgpu                                                  fg-scene
```

`fg-fgdata` is the crate that does not exist yet: it is the 2.5 k lines of FG
bindings currently in `fg-assets`, which must move out (ADR 0004 step S4).

### 2. Subtree ownership (the rule that kills the guessing)

| subtree | owned by | written by |
|---|---|---|
| `/fdm/jsbsim/**` | the FDM | FDM only; scripts/commands send **commands** |
| `/sim`, `/controls`, `/instrumentation`, `/environment`, `/canvas`, `/ai`, `/engines` | FG's engine side | our "engine-side defaults" module, once, and then Nasal/menus |
| `/sim/<aircraft>/**`, `/sim/menubar`, `/sim/view[n]` | the aircraft's data | loader + Nasal |
| everything else | Nasal | Nasal |

Consequences, each already paid for:

- "ask the FDM for a property" is only legal if the model **declares** it
  (`keep_declared`, ADR 0004 S2c);
- a write to `/fdm/jsbsim/**` from a script is a **command** (JS-07) and travels
  as one, not as a mirrored value;
- a value the FDM publishes is never echoed back (that is how a servo loop
  oscillates).

### 3. Routing, not polling

The router (`fg-sim/src/live/router.rs`) is the only place that knows the table
above:

- **down** (`Command` queue): what scripts/menus/commands wrote, batched at the
  packet rate, filtered by ownership and by what the model declares;
- **up**: the values the link publishes, applied as changes into the tree
  (`Delta` or `Complete`, per `Payload`), waking listeners exactly as a local
  write does.

No fixed property list, no seed learning, no `--property` guessing: the future
in-process FDM (ADR 0002) plugs in as another `SimLink` and the router's down
path becomes a plain function call.

### 4. What "Nasal optimized" means here

Not a faster parser: the cost is in the **bindings**, and the bindings are the
tree API. So:

- `props.Node` handles carry a `NodeId`; no path string is re-resolved on every
  `getValue()` (today every `_get*` goes through a `NodeId`, keep it that way and
  make `getNode` cache per call site only if a measurement asks for it);
- `getprop`/`setprop` stay string paths (that is FG's API), but the tree caches
  the last path resolved (one-entry cache per tree; measure first);
- listener delivery is a queue drained once per frame (`pump`), never a callback
  inside `setprop` — already the case, keep it;
- every optimisation is measured with `scripts/nasal-bench.sh` (to be written:
  G91 load, per-frame callback cost, `getprop`/`setprop` per second) before and
  after. No number, no change.

## Milestones

| # | work | acceptance |
|---|---|---|
| **M1** | `fg-props`: attributes **enforced** (READONLY, WRITE_BARRIER), `getPath/getName/getIndex/getChild/getParent/getChildren` exactly as `nasal-props.cxx`, `<property type= n= writebarrier=>` from XML | conformance corpus: every `menubar.xml`, `-set.xml` and dialog in `$FG_ROOT` loads; a diff of our flattening against `scripts/props-diff.sh` shows only the engine-side subtrees missing |
| **M2** | Nasal completeness: the 4 remaining load errors (`modules`, `debug.dump`, `DelayTime`, `tyresmoke_system`) then 0 errors on the G91 and the c172p | G91: `22 script, 0 errori`, 0 failed callbacks, no hang; `scripts/nasal-diff.sh` still 6/6 vs the C oracle |
| **M3** | `fg-fgdata` extracted from `fg-assets` (ADR 0004 S4), **menus** moved to `fg-menu` + `fg-command` | the menubar instance count and every `<enabled>` state match FG's own tree (`--fg` dump); a click runs the same command locally |
| **M4** | the **router**: ownership table above, both directions, replacing the `<output>` list and the seed loop | G91: the cockpit switches move without `--fg`; no `Unknown property` in JSBSim's log; the link's traffic is change-driven (measured) |
| **M5** | one property representation for the renderer (ADR 0004 S3) | `PropMap` gone; `fg-sim` no longer depends on `fg-scene` |

Order matters: M1 before M2 (Nasal reads what the tree can express), M2 before
M3 (menus are Nasal-driven in FG), M4 after M2/M3 (the router routes *their*
writes).

## State (2026-11-20)

Done while investigating the G91 (all measured, all documented):

- **bootstrap order** is now FG's (`fg_init.cxx`: Nasal *last*): the FDM's 1 855
  declared properties exist before the aircraft's scripts run — 954 → 2 779
  properties at script time, failed callbacks 8 → 1 (`docs/property-tree.md` §2.b);
- `getNode(path, 0)` on a missing node is **nil** (the C: `propNodeGhostCreate`
  returns `naNil()`); the "null handle" idea was wrong and making it real spins
  `set_livery.nas` for ever. Regression test included;
- the duplicated `setlistener` (public one did not create the node for the
  `initial` call) is fixed — `Nasal/string.nas:498` no longer fails on any
  aircraft;
- the FDM's `<output>` list is filtered by `keep_declared`; the G91's stand-alone
  FDM starts (`docs/backlog.md` §4).

### M2, first measurement (2026-11-20)

Verified against the C oracle **before** touching anything:

| gate | before | after |
|---|---:|---:|
| differential corpus (`test/nasal/*.nas`) | 6/6 | **15/15** |
| `.nas` reali che il parser accetta | 502/511 | **510/511** |
| primitiva più lenta / più veloce vs C | — | 3.7× / 2.0× |
| parsing dei 511 `.nas` | 2 035 µs/file | 2 035 µs/file |

The 9 rejected files were **7 real parser gaps** (the C accepts them, our parser
did not), now implemented and pinned by corpus files 07-15: elided call
arguments, compound assignment after `var`, loop labels
(`while (ETICHETTA; cond)`, `for (ETICHETTA; …)`), triple-quoted strings,
adjacent string literals, empty `if` bodies, `()` / `return()`, loops as
expressions. The remaining rejected file (`canvas/gui/widgets/Frame.nas`,
`func(;)`) is rejected by the C too — parity, not a gap.

Two deliberate documentations came out of it: `break(ETICHETTA)` does not
resolve in this Nasal (the C errors, we resolve — a superset no script uses),
and the value a loop-expression leaves in a `var` is not usefully specified
(corpus 15 covers only the form `weather_scenario.nas` relies on).

Baselines moved up, audited and by the exact amount: `interp.rs` 1 330 → 1 395,
`parser.rs` 886 → 1 061, `interp.rs` → 1 418, `nasal_host.rs` → 2 518 (seven
constructs, the frame work, the local-slot resolution, the FG bootstrap). `parser.rs` crossing a thousand lines is the next
file to split (statements vs expressions), and it is recorded here so it is not
forgotten.

### M2, fgdata's core Nasal (2026-11-20, measured)

`--nasal-core` now follows FG's bootstrap: the `globals` module runs **in the
global namespace** (FG's `_globals.globals == _globals`), `stat`/`readln` exist
as globals, the `aircraft` stub is gone (fgdata's module owns the name), the
core gets `/sim/fg-root`/`/sim/fg-home` before it runs, `setlistener` accepts a
node, and `props.Node._g` exists. Measured on the G91: 57 listeners and 2 954
properties instead of 32/2 779. It stays **off by default** until the four
remaining callback errors are zero (`docs/backlog.md` §3), because turning it on
changes every aircraft's behaviour.

### M2, performance pass (2026-11-20, measured)

`scripts/nasal-bench.sh` (same source, both interpreters, best of 5):

| benchmark | C (ms) | Rust before | Rust after |
|---|---:|---:|---:|
| 200k function calls | 39 | 127 | 78 |
| 300k loop iterations | 25 | 108 | 74 |
| 20k hash insert/lookup | 9 | 18 | 15 |
| 50k append + 100k iterations | 11 | 38 | 26 |
| 20k string concatenations | 4 | 8 | 6 |
| `fib(24)` | 17 | 59 | 35 |

Five changes, each kept only because it moved a number: interned identifiers,
call frames as vectors, boxed `EvalErr` (72 → 40 bytes per returned `eval`),
compact `Stmt` (168 → 88, neutral but guarded by `tests/layout.rs`), thin LTO
(also measured on the renderer: 9.3 → 6.5 ms/frame). And one **cliff** found by
a synthetic case: 2 000 globals made a loop 13.6× slower than C because the
chunk frame was a linear scan — `Vars` is now a hybrid (vector, promoted to a
map over 64 names), and that case is 0.8× C.

Not done: M1, M3-M5 as specified above. The next four items are the Nasal helpers
named in M2, one at a time, each with its test.

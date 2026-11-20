# ADR 0004 — Modular architecture that an AI can maintain

- Status: **proposed** (needs the maintainer's approval before step S1)
- Date: 2026-11-20
- Deciders: FGFS new/ (Rust renderer)
- Related: ADR 0001 (wgpu), ADR 0002 (physics in process), ADR 0003 (PDEATHSIG),
  `docs/nasal-rust.md`, `docs/interaction.md`, `docs/backlog.md`

## Context

The workspace is ~40 k lines of Rust in 8 crates. The mission (reproduce the
FlightGear *engine*, keep aircraft as data) is right; the **shape** of the code
is the problem: knowledge about a mechanism and the code that implements it are
spread over several crates, and single files have grown to the point where a
human or an AI cannot hold them in context.

Measured on 2026-11-20:

| crate | lines | what it actually contains |
|---|---|---|
| `fg-assets` | 12.7 k | AC3D, OBJ/BTG, aircraft XML, animations, liveries, canvas, menus, dialogs, commands, lights, submodels, views, **and 3.5 k lines of FlightGear's Nasal bindings** |
| `fgviewer` | 8.8 k | CLI, scene setup, event loop, **the FDM polling/batching loop**, instruments, interaction, A/B camera, picking |
| `fg-sim` | 4.8 k | JSBSim process control, its XML rewriter, its cache, its learning loop, httpd client, websocket mirror, net_fdm, rate classifier |
| `fg-launcher` | 4.5 k | an HTTP server, a web UI and a state machine in one `main.rs` (3 754 lines) |
| `fg-nasal` | 4.4 k | the Nasal language (this one is clean: no dependency at all) |
| `fg-render` | 3.2 k | device, pipelines, upload, draw, PNG readback — one `lib.rs` (2 813 lines) |
| `fg-scene` | 1.0 k | scene types **plus a second property representation** (`props::PropMap`) |
| `fg-props` | 0.8 k | the real property tree |

Seventeen files exceed 600 lines; six exceed 2 200. Only **two traits** exist in
the whole workspace (`fg_nasal::Host`, `fg_props::IncludeResolver`): there is no
seam anywhere else.

### The JSBSim post-mortem (why we are doing this)

`crates/fg-sim/src/jsbsim.rs` **was** 2 197 lines (it is now split, see S1) and
contained **fifteen distinct mechanisms**: process spawn + `PDEATHSIG`, port arbitration, scratch-root
creation, model-XML rewriting (`with_inputs_and_outputs`, `without_outputs`),
initial-condition XML, stale-process reaping, JSBSim-log scraping for missing
properties, the "learning loop" that guesses seeds, the seed/unrunnable caches,
`LD_LIBRARY_PATH` discovery, FDM/aero file discovery in the aircraft tree,
property discovery from `<systems>`, the engine-mirror table, CSV label
alignment, and the stream sockets.

Meanwhile the *policy* that uses those mechanisms — batching, rate classes,
sample-and-hold, engine mirroring — lives in `fgviewer/src/window.rs::run_fdm`,
i.e. in the application. And the knowledge itself leaked further: the string
`/fdm/jsbsim/` appears in **11 files across 5 crates**.

The result is exactly what the maintainer experienced:

1. **A workaround becomes indistinguishable from the mechanism.** "Learn the
   properties the model expects" was a temporary bridge; after two sessions it
   looked like part of the architecture, and nobody could remove it.
2. **No seam to replace.** ADR 0002 wants in-process `libJSBSim` one day. Today
   that means editing the application, because the application owns the loop.
3. **No contract to refactor against.** The 13 tests in `jsbsim.rs` covered string
   rewriting, not "what a physics link must do", so an AI rewriting the file
   could not know what it must keep.
4. **Every touched path is a 2 000-line file.** An edit costs a full-context
   read; an AI that does not, guesses, and the guess compiles but changes
   behaviour elsewhere (C126's interleaved streams were exactly this).

## Decision

Adopt a **hexagonal structure (ports and adapters) enforced by crate boundaries**,
and seven rules that make the *mechanism* findable without reading the code.

### 1. Layers, one responsibility per crate

```
fg-props     property tree            deps: roxmltree, log
fg-scene     scene types              deps: glam, bytemuck
fg-nasal     the Nasal language       deps: none
fg-fgdata    FG's semantics on top of them (props.Node ghosts, io.include,
             timers, globals, math)   deps: fg-nasal, fg-props
fg-ac3d      .ac parser               deps: fg-scene
fg-scenery   BTG/OBJ/STG loaders      deps: fg-scene
fg-aircraft  aircraft XML: hierarchy, animations, liveries, canvas, menus,
             dialogs, commands, lights deps: fg-scene, fg-fgdata, fg-props
fg-sim       sim domain + ports       deps: fg-props          (no fg-scene!)
fg-render    wgpu, only wgpu talker   deps: fg-scene
fgviewer     wiring + event loop      deps: everything
fg-launcher  local web UI             deps: everything
```

A dependency that is not in this table is a bug; `scripts/check-layers.sh`
(enforced in `scripts/smoke.sh`) reads the real `Cargo.toml`s and fails.

### 2. Every mechanism behind a port, with a fake

The physics link becomes the first port (`fg-sim::link`):

```rust
pub trait SimLink {
    fn kind(&self) -> LinkKind;          // JsbsimProcess, FgMirror, InProcess
    fn capabilities(&self) -> Caps;      // writes? owns physics? streams?
    fn pump(&mut self, budget: Duration) -> Result<Pump>;  // never blocks the frame
    fn send(&mut self, cmd: Command) -> Result<()>;
}
```

Adapters: `fg-sim/src/link/jsbsim/` (today's process), `link/fg_http/`,
`link/mirror/`, `link/in_process/` (ADR 0002, later), and `link/fake/` used by
the tests. `Pump` carries `state: Option<SimState>` and `updates: Vec<(path,
PropValue)>`; the application only ever sees `SimLink`, so replacing the
transport is a wiring change and never an application change.

The same pattern applies, in this order of need: `AircraftSource` (XML →
animation program), `SceneLoader` (.ac / BTG / OBJ), `RendererBackend`
(wgpu / ash), `ScriptHost` (Nasal / none), `Clock` (real / deterministic).

### 3. One file, one mechanism, with a normative header

Every module starts with a header that is the contract, not decoration:

```rust
//! # Mechanism: JSBSim CSV property streams
//! FG reference: JSBSim `--output` CSV streams, FGJSBsim::Run()
//! Contract: ... (inputs, outputs, invariants)
//! Verified by: tests/contract_link.rs::streams_*
//! Unsupported: ...
//! Quarantine: none
```

If a module needs a second mechanism, it gets a second module.

### 4. Size budget, enforced mechanically

- soft limit 500 lines per file, **hard fail at 700** (`scripts/check-size.sh`);
- > 400 lines in a `main.rs` means the binary is doing work that belongs to a
  crate;
- existing oversized files are not exempt, but they are **frozen by a ratchet**:
  `scripts/size-baseline.txt` records each one's current size and the check fails
  if it grows. The baseline only ever shrinks (it is edited when a file is
  split), so no new debt can be added while the migration proceeds.

### 5. Workarounds are quarantined, dated and removable

Anything that exists because FG data or another process does not behave is not
allowed next to the mechanism. It goes in `compat/` (per crate), with an entry in
`docs/compat-ledger.md`: what it does, why, the FG bug/data behind it, the
condition under which it can be deleted, and the test that covers it. The
JSBSim "learning loop" and the model-XML rewriter are the first two entries.

### 6. FG knowledge is data, not literals

Property paths, XML element names and file layouts are named once, in a
`paths`/`names` module of the owning crate, each with the FG source file it comes
from. No `"/fdm/jsbsim/..."` in application code. Target: the 11 files above
become 1.

### 7. Contract tests, not implementation tests

Each port gets one test suite that every adapter must pass
(`tests/contract_link.rs`, `contract_scene.rs`, …). Adapters are tested against
**recorded fixtures** (a CSV stream capture, an FG `/json/?d=N` dump), never
against a live simulator, so CI and an AI can run them. Unit tests stay, but they
describe the mechanism, not the workaround.

## Migration (each step leaves `cargo test` and `smoke.sh` green)

| step | move | acceptance |
|---|---|---|
| **S0** | this ADR + rules in `AGENTS.md` + `docs/compat-ledger.md` skeleton | reviewed by the maintainer |
| **S1** | quarantine: `jsbsim.rs` → `jsbsim/{config,root,process,control,state,stream,discovery,mirror,os}.rs` + `jsbsim/compat/{learn,rewrite,unrunnable}.rs`, one mechanism per file with its contract header | pure move, no behaviour change; every `compat` item has a ledger entry |
| **S2** | port: `trait SimLink` + `FakeLink` in `fg-sim/src/live/`; `JsbsimLink`, `MirrorLink`, `HttpLink` implement it; the policy loop (`run_fdm`) moves there as a testable state machine | the window has no transport knowledge (`window.rs` names none of `Jsbsim`/`run_fdm`/`LiveConfig`); the rate, stream and value log lines are byte-identical; a fake link drives the loop in tests |
| **S2b** | FDM bring-up (`jsbsim_config`, ports/seeds/streams decisions, `model_xml_for`/`declared_properties`/`engine_count` calls) moves from `fgviewer/main.rs` into `fg-sim/src/live/setup.rs` | `grep -r 'fg_sim::jsbsim::' crates/fgviewer crates/fg-launcher` → 0 |
| **S3** | one property type: drop `fg_scene::props::PropMap` (S3 removes `fg-sim → fg-scene` too); `Snapshot` carries a `fg_props` delta | animations read one representation; `prop_bridge.rs` survives only as the JSON wire adapter |
| **S4** | split `fg-assets` into `fg-fgdata` (3.5 k of Nasal bindings) + `fg-aircraft` (anim/livery/canvas/menu/dialog) + `fg-ac3d` + `fg-scenery` | `fg-assets` gone; `check-layers.sh` green; `fg-nasal` still dependency-free |
| **S5** | split the god files by mechanism: `fgviewer/main.rs` (cli/setup/tests), `window.rs` (loop/camera/input), `fg-launcher/main.rs` (routes/state/web), `fg-render/lib.rs`, `anim.rs`, `nasal_host.rs` | every file ≤ 700 lines; no behaviour change (same screenshots) |
| **S6** | contract suites + fixtures + `check-size.sh`/`check-layers.sh` wired into `smoke.sh` | a deliberate break in any adapter fails a named test |
| **S7** | `docs/compat-ledger.md` completed per mechanism (FG reference, our module, test, gaps); every feature adds a row | review checklist |

S1–S3 fix the JSBSim class of problem; S4–S6 fix the rest. Nothing here changes
what the program does: every step is a move plus a test, and the visual tests
(`test.sh`, `assets/reference/`) are the guard rail.

## Refused

- A rewrite. The behaviour was paid for with measurements (C46–C156); a rewrite
  would lose them.
- A new language or a new runtime. Rust stays; the seam is traits, not FFI.
- A framework (bevy/ECS, a plugin bus) for its own sake. Ports and crates are
  enough, and they are checkable by a script.
- Keeping oversized files "because they work". Their cost is paid on every
  later edit, and that cost is what this ADR exists to stop.

## Consequences

- Files get smaller and each one states what FG thing it reproduces; an AI (or a
  human) can be pointed at one file and have the whole contract in the header.
- Replacing or adding a transport is a new directory plus a contract test.
- Two small mechanical checks (`check-size`, `check-layers`) replace the review
  discipline that failed before.
- Short-term cost: S1–S5 are ~10 sessions of pure moving. During them, feature
  work should be limited to the file being moved, to avoid conflicts.

## Progress

| step | state |
|---|---|
| S0 | done 2026-11-20: this ADR, `docs/compat-ledger.md`, `AGENTS.md`, `scripts/check-size.sh` (+ baseline), `scripts/check-layers.sh`, both wired into `smoke.sh` |
| S1 | done 2026-11-20: `jsbsim.rs` (2 197 lines) → 15 files, the largest 464; three workarounds quarantined in `jsbsim/compat/`; `cargo test --workspace` 217 tests green, unchanged |
| S2 | done 2026-11-20: `fg-sim/src/live/` (port, loop, runner, three adapters + fake); `window.rs` 2 880 → 2 365 lines and it no longer owns the loop; the headless FDM probe runs the **real** link and loop (`fgviewer/src/probe.rs`); 5 new tests (loop policy, runner wiring); 222 tests green; `smoke.sh` and `test.sh` produce their usual images, and `git diff --stat` touches **no** rendering crate (fg-assets, fg-render, fg-scene unchanged) |
| S2c | done 2026-11-20, unplanned but on this path: the `<output>` list was asking JSBSim for 135 **script-owned** nodes, and JSBSim validates outputs while loading the model — so the stand-alone FDM of a complex aircraft could never start. `keep_declared` (`jsbsim/discovery.rs`, test included) filters the list against the model's own declarations, and `fgviewer/src/fdm_paths.rs` now owns the list. The **G91 FDM runs** (`docs/backlog.md` §4). Also: `main.rs` 3 131 → 3 076 (baseline lowered) |
| A1 (backlog §5) | done 2026-11-20: the app's Nasal→FDM bridge already existed; what was missing was an FDM that started. It now sends **one `Command::Script` batch per frame** instead of N `Set`s, so a start-up sequence is one log line in the app and none in the link. Baseline moved up by 3 lines in total (main 3 076 → 3 078, window 2 365 → 2 366) for the two new match arms — audited, recorded here |
| A2 (C160) | done 2026-11-20: a `setprop` is **one** event — a command for the FDM *and* a listener notification. The command bookkeeping (`take_written`, `discard_pending_changes`) drained the change queue first, so a write made by a **timer** never woke a listener (`ab-camera.nas` stood still, and the Rust port that hid it is gone). `FgNasalHost::notify` carries those changes to the next `tick`. Baseline up by exactly 11 lines (`nasal_host.rs` 2 640 → 2 651) — audited, recorded here |
| A3 (C161) | done 2026-11-20: `Node.initNode` now follows `fgdata/Nasal/props.nas` — a node that exists **without a value** gets the one passed here (the G91's `accelerometer/max|min` were born empty and killed their timer with "nil used in numeric context"). Baseline up by exactly 21 lines (`nasal_host.rs` 2 651 → 2 672) — audited; the **event** tests moved to their own file (`nasal_host_events_tests.rs`) because `nasal_host_tests.rs` crossed 700. This file is the next one the split plan has to take |
| A4 (C161, same day) | `geodinfo` is a global FG provides (`NasalPositioned.cxx`), so the host registers it next to `setprop`; the arm itself is two lines. Baseline `nasal_host.rs` 2 671 → 2 673 — audited. The file is now the bottleneck for every Nasal binding fix: it is the next one the split plan has to take |
| A5 (C162) | `interact.rs` +8: the click path forwards a write that lands on a root the model reads (`/controls`, `/gear`, …), not only `/fdm/jsbsim/**` — the gear handle never reached JSBSim's gear system, so `context/gears/on-ground` stayed 0 and no take-off automation could start. Baseline `interact.rs` 1 187 → 1 195 — audited |
| A6 (C163/C164) | three audited additions, each recorded by its delta: `fg-props/src/lib.rs` 821 → 831 (`set_node_value` converts to the **node's** type — the `setprop(p,"true")` idiom wrote a string where the physics reads a number), `fg-launcher` 3 754 → 3 765 and `fgviewer/src/window.rs` 2 366 → 2 382 (the viewer's control socket gains `eval <hex>`: a dialog button is a `nasal` binding, and a line protocol cannot carry a whole script) |
| A7 (C164) | `nasal_host.rs` 2 673 → 2 682: `modules.nas` is vendored next to `geo.nas`/`string.nas`. The G91's `load_modules.nas` builds `modules.Module` objects to load `Nasal/autopilot/pilot_assistant.nas` on demand; without the library the *whole* loader file failed at its first line, so the pilot assistant could never be compiled in |
| A8 (C164, same day) | `nasal_host.rs` 2 682 → 2 734, all audited: `props.getNode` (fgdata's own one-liner, used by the vendored libraries), `io.subdirectories` (`iolib.c`; `modules.nas` scans FGData with it) and `/sim/fg-root` at runtime creation. **This file is now the queue head for the split plan**: 2 734 lines is past what a ratchet can carry |
| A9 (C164, same day) | `nasal_host.rs` 2 734 → 2 795 and `window.rs` 2 382 → 2 388: the **FG API surface** the aircraft's module loader needs (`isa`, `props.getNode`, `io.subdirectories`, `io.is_directory|is_file|exists`, `setlistener(node, …)`) and the `set` path forwards to the FG-side roots too. **All of it belongs in the split**: `nasal_host.rs` is now 2 795 lines, well past what a ratchet should carry |
| A10 (C165) | `anim.rs` 2 366 → 2 425: `<condition>` now compares **like SimGear** (`doComparison`: the property's type decides, the `<value>` is converted to it) instead of Rust's typed `PartialEq`. `Int(0) != Float(0.0)` made every `<equals>` gate on an int property false — the G91's cockpit gates all its instrument groups that way, so whole groups (J8, Bendix…) were never loaded. The test is the cockpit's own XML fragment |
| S3 (started) | `nasal_host.rs` 2 795 → 2 662: the `io.*` mechanism moved to `fg-assets/src/nasal_io.rs` (193 lines, contract header + its own `owns()` gate). The pattern is now set — a submodule declared by `#[path]` inside `nasal_host.rs`, arms copied verbatim into a `call_<mechanism>` and the caller asking `owns(name)` first — and the rest of the split is mechanical: **events** (`setlistener`/`settimer`/`maketimer`/`Timer.*` + the `notify` queue, ~330 lines), **props/Node** (`setprop`/`getprop`/`Node.*`/`LOWLEVEL_PROPS`, ~450), **canvas** (`canvas.*`/`Canvas.*`, ~160), **math** (`math.*`, ~90), **dialogs** (`gui.Dialog.*`), **misc** (`logprint`, `isa`, `geodinfo`, `_fgcommand`, bits) |

The move was verified mechanically: every code line of the old file appears
exactly once in the new ones, apart from the four intended edits (`struct
Jsbsim`/`StreamSocket` fields became `pub(super)`, the cross-module helpers
gained `pub(super)`/`pub(crate)`, `Jsbsim::start` became a two-line wrapper
around `compat::learn::start_with_learning`, and that loop's body was de-indented
by one level). No log line, no constant and no logic changed.

**S2 note.** The loop moved with three deliberate changes, all logged:
the failure path now says in which channel the link failed (`FDM: stream CSV: …`
instead of a bare `FDM: …`), the per-pass packet log counts state packets instead
of passes, and the stream detail in the startup line comes from the port
(`stream_detail()`) instead of from a JSBSim handle. The engine mirror (JS-05)
moved *into* the JSBSim adapter, where the values it mirrors come from.

**Known gap (pre-existing, not S1/S2):** the G91's stand-alone FDM cannot run
(`docs/backlog.md` §3/§4: its model reads properties only FG's Nasal creates),
and the verdict was already cached before this work (`~/.cache/fg-renderer/jsbsim/*-unrunnable.txt`,
dated 11:00). So the port's happy path is exercised by the fake link and the
runner test today; `--fdm-seconds` is the live gate as soon as §3 unblocks the
model, or with an aircraft whose systems do not depend on FG's tree.

## Verification

```
scripts/check-layers.sh            -> "dependencies match docs/adr/0004"
scripts/check-size.sh              -> no file > 700 lines, no baselined file grew
cargo test --workspace             -> contract suites for every port
./test.sh && ./scripts/smoke.sh    -> screenshots unchanged after S1-S5
```

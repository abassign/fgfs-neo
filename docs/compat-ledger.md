# Compatibility ledger

Every place where the code does something **because FlightGear's data or another
process does not behave** is listed here. Rule (ADR 0004 §5): such code lives in a
`compat/` module of the owning crate, carries the ID below in its header, and is
deleted when the *removal condition* becomes true. A workaround that is not in
this file is a bug.

| ID | Where | What | Why | Covered by | Removal condition |
|---|---|---|---|---|---|
| JS-01 | `fg-sim/src/jsbsim/compat/learn.rs` (`start_with_learning`, `missing_properties`, `merge_seeds`, `read_learned`/`save_learned`) | "learning loop": scrape JSBSim's log for properties it cannot resolve, seed them, restart, cache the result per aircraft | a stand-alone FDM aborts on the first **genuinely FG-only** property a model reads (`/sim/fdm-initialized`, `bushkit`, `/engines/engine[0]/n1`). Measured 2026-11-20: most of what it used to chase were **our own** `<output>` requests (135 of 517 on the G91); the stream list now excludes only the nodes the scripts `initNode` themselves (C158), and `without_our_outputs` keeps those names out of the loop, so the G91 starts with no round at all | `cargo test -p fg-sim` (seeds/merge), run log `FDM: N proprietà imparate` | `docs/backlog.md` §3 done (FG Nasal creates them) or in-process JSBSim sharing FG's tree (ADR 0002) |
| JS-02 | `fg-sim/src/jsbsim/root.rs` (`with_inputs_and_outputs`) + `jsbsim/compat/rewrite.rs` (`without_outputs`) | the aircraft's model XML is copied and rewritten: its `<output>` blocks dropped, ours added | the model's own `<output>` lists FG-only properties and JSBSim aborts **while loading** the model | unit tests on the rewriter | same as JS-01; also removable when the FDM can be given streams without touching the model file |
| JS-03 | `fg-sim/src/jsbsim/compat/unrunnable.rs` | negative cache: "this model cannot run stand-alone", with the reason | without it every render pays ~25 s of failed launches | run log, `cargo test -p fg-sim` | JS-01 gone and the diagnosis is a single cheap check |
| JS-04 | `fg-sim/src/jsbsim/stream.rs` (`align_labels`) | CSV columns are mapped through JSBSim's own `<LABELS>` line, and merged with the declared property list | JSBSim silently drops unresolvable columns, which would shift every following value. Since C158 the stream list is no longer pre-filtered by what the model XML declares (that dropped `propulsion/engine[0]/n1`), so this alignment is what keeps the datagrams correct | `cargo test -p fg-sim` | streams request only properties the FDM truly has (JS-01 gone) |
| JS-05 | `fg-sim/src/live/jsbsim.rs` (`JsbsimLink::mirror_engine`) | FDM engine state is copied to `/engines/engine[i]/{n1,n2,…}` | FG's glue does this in `FGJSBsim::Run()` and the aircraft's model reads it (ORPHEUS_MK_803 spool-up) | screenshot + `--probe-objects` on the G91 | a port that owns the "FG↔FDM glue" role (ADR 0002 step 2) |
| JS-06 | `fg-sim/src/jsbsim/os.rs` (`kill_stale_jsbsim`, `die_with_parent`, `port_in_use`) + `jsbsim/root.rs` (`prune_dead_roots`) | stale-process reaping, `PR_SET_PDEATHSIG`, port arbitration, root pruning | see ADR 0003: a viewer killed without destructors leaves a child that owns the ports and pollutes the stream | `cargo test -p fg-sim`, manual `kill -9` check in ADR 0003 | the process adapter disappears (in-process physics, ADR 0002) |
| JS-07 | `fgviewer/src/window.rs` (Nasal→FDM forward, `fdm_paths::forwarded_writes`) + `fg-sim/src/live/{port,fdm_loop}.rs` (`Command::Script`) | the aircraft's scripts write their commands into `/fdm/jsbsim/**` in our tree; they are batched and sent to the FDM child process. A path the scripts **write** travels even when the FDM also publishes it (C159: `bus[2]/primary-inverter/sw` is declared by the model, so it is streamed, and dropping the write left the inverter off forever) | the FDM has its **own** property tree: in FlightGear the scripts and JSBSim share one `SGPropertyNode` tree, so `setprop` is the command channel | unit test `script_commands_reach_the_link_without_click_bookkeeping`, windowed run `Nasal → FDM: N comandi` | the FDM shares our tree (ADR 0002, in-process physics) |
| JS-08 | `fg-assets/src/nasal_host.rs::load_core` | after fgdata's core Nasal runs, our `io.readfile`/`io.writefile`/`io.stat` are put back over the Nasal ones | `fgdata/Nasal/io.nas` defines `readfile` on `bits.buf`/`open`/`read` (the binary-buffer API of `bitslib.c`), which we do not have yet; without this the core's `io.include` fails on `bits` | `G91 --nasal-core`: no `undefined symbol: bits` | a `bits` module (buf/string/open/read) exists in Rust |
| VIS-01 | `fgviewer/src/main.rs` (live alignment, `contact_offset`) | the visual model is aligned to the FDM contact with a hand-measured offset (~-0.06 m) | JSBSim's gear height (1.456 m) is not derivable from the model's data; every bogey `<z>` gives the same 4.7788 ft | `docs/backlog.md` §1 measurements | the contact height is found in `FGLGear`/`FGInitialCondition` and expressible as data |
| LGT-01 | `fg-assets/src/lights.rs` | `<dim-factor>` defaults to 1.0 when the property is missing | FG has those properties; without them the light must stay **off** | screenshot per light | the default is 0 (proposed in `docs/backlog.md` §3) and the lights test covers it |

## How to add an entry

1. Write the code in `compat/`, with the ID in the module header.
2. Fill every column: the *why* must be an observation (log line, measurement,
   FG source file), not an opinion.
3. Add the test that would fail if the workaround changed.
4. State the removal condition — if you cannot, the workaround is really a
   design decision: it belongs in an ADR, not here.

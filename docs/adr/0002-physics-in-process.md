# ADR 0002 — Physics in the renderer's own process

- Status: **proposed** (the latency that motivated it is fixed, see C104)
- Date: 2026-11-09
- Deciders: FGFS new/ (Rust renderer)

## Context

Today the renderer process owns the property tree, the Nasal runtime, the
animation evaluator and the mouse/cockpit interaction, but **not the physics**:

| mode | where the physics runs | the link |
|---|---|---|
| `--jsbsim` | a child `JSBSim` process | `FGNetFDM` packets over UDP (state), a `SOCKET` line protocol over TCP (commands and property reads) |
| `--fg` | a running FlightGear | websocket property mirror (read) + `POST /run.cgi` (write) |

The maintainer's report was "the reaction between the viewer and the logic is
always slow, slow effects get lost - it would be better to have everything in one
program like FGFS".

**Measured cause (C104)**: not the process boundary. The property channel read
**one property per JSBSim tick**, so 48 `/fdm/jsbsim/**` values needed ~0.8 s per
cycle (~1.2 Hz per property). Every needle and switch drawn from those values
moved at about one update per second. Batching the reads (JSBSim drains its whole
input buffer in one tick: 100 properties answered 10.5 ms after they are asked)
brings every property to **60 Hz** with the same two processes - a 50×
improvement without touching the architecture.

## Decision

Keep the two-process link for now, and finish the latency work in the link
(batched reads, no ack waits, background write path). Plan the in-process physics
as a separate, option-preserving step:

1. **Link JSBSim as a library** (`libJSBSim`, C++): FFI bindings in `fg-sim`
   (`#![deny(unsafe_code)]` stays outside a small audited module), the FDM stepped
   from our frame loop (or its own thread) at a fixed rate. No UDP, no TCP, no
   serialisation of properties.
2. The renderer then reads `/fdm/jsbsim/**` from **the same property tree** the
   animations already read: no mirror, no overlay, no staleness.
3. `--fg` stays as the "Compatibility" mode (FlightGear's own JSBSim and systems),
   because the mission is to reproduce FG, not to replace it.

## Consequences

- Latency budget now (measured in `--jsbsim`): click → physics ≤ 7.8 ms
  (integrator and batch both at 128 Hz), drawn value → frame ≤ 16.7 ms:
  **≈ 32 ms**, down from ~1 s. The remaining hops are
  ~10–20 ms.
- In-process JSBSim would remove those hops and the packet serialisation, at the
  cost of FFI surface (JSBSim's API is large and C++-ABI-unstable), build
  complexity (the C++ toolchain becomes a hard dependency of a Rust build) and
  the risk of two copies of the property tree (JSBSim has its own).
- Until then the rules stay: **nothing in the frame path waits on the physics**
  (no synchronous acks, no synchronous HTTP), and every link reports its rate so
  a regression is visible (`FDM: N values published, 60 batches/s`).

//! # Mechanism: stand-alone JSBSim as the flight dynamics model
//!
//! The renderer does not link JSBSim: it **runs** the `JSBSim` binary that
//! FlightGear already builds, and talks to it through the interfaces upstream
//! provides for exactly this:
//!
//! * **state in** — `FGNetFDM` packets over UDP (`<output type="FLIGHTGEAR">`),
//!   the same struct a visual front-end reads ([`crate::net_fdm`]);
//! * **controls out** — the `SOCKET` input: a line protocol
//!   (`set fcs/elevator-cmd-norm 0.2`) over TCP;
//! * **properties in** — one CSV datagram per step, split into rate classes.
//!
//! FG reference: `FDM/JSBSim/JSBSim.cxx` (`FGJSBsim::Init`/`Run`), `FGFDMExec`,
//! `FGPropertyManager`, and JSBSim's `--root`/`--aircraft`/`--property` line.
//!
//! ## Files (one mechanism each, ADR 0004)
//!
//! | module | mechanism |
//! |---|---|
//! | [`config`] | what to start: `Initial`, `Config`, where the caches live |
//! | [`root`] | the scratch root JSBSim expects, the model copy with our I/O |
//! | [`process`] | spawning, handshake, lifecycle (`start`, `stop`, `Drop`) |
//! | [`control`] | the SOCKET command channel: `set`/`get`, pipelined batches |
//! | [`state`] | the `FGNetFDM` state packets |
//! | [`stream`] | the CSV property streams and their `<LABELS>` alignment |
//! | [`discovery`] | what the aircraft's model declares (FDM file, nodes, engines) |
//! | [`mirror`] | FG's `/engines/engine[i]/…` mirror (`FGJSBsim::Run`) |
//! | [`glue`] | FG's **controls → FCS** copy (`JSBSim::copyFromControls`) |
//! | [`os`] | ports, stale processes, `PDEATHSIG`, cache paths, `LD_LIBRARY_PATH` |
//! | [`compat`] | **workarounds only**, one entry each in `docs/compat-ledger.md` |
//!
//! ## The property manager's root prefix (measured, C169)
//!
//! JSBSim resolves a **relative** name under its root prefix `/fdm/jsbsim/` and a
//! name with a **leading `/`** under the real root. In FlightGear the real root
//! *is* FG's tree (`FGPropertyManager(globals->get_props())`), which is how an
//! aircraft `<system>` reaches FG's own nodes: `Systems/G91-autopilot.xml` writes
//! `/controls/engines/engine/throttle` — FG's `FGControls` node — and FG's
//! `copyFromControls` hands it to the FCS. With a child process the two halves
//! are two trees, so the absolute writes are published as they are (`native_path`
//! keeps a leading `/`) and the copy is [`glue`].
//!
//! ## Unsupported
//!
//! * in-process `libJSBSim` (ADR 0002): this module is the process adapter;
//! * transports other than UDP/TCP loopback;
//! * JSBSim state FG fills from C++ getters and the model does not expose (see
//!   [`mirror::ENGINE_MIRROR`]).

mod compat;
mod config;
mod control;
mod discovery;
pub mod glue;
mod mirror;
mod os;
mod process;
mod root;
mod state;
mod stream;

#[cfg(test)]
pub(crate) mod test_support;

pub use compat::ground::{TERRAIN_ELEVATION_FT, terrain_elevation_ft, terrain_elevation_moved};
pub use config::{Config, Initial, classes_path_for, paths_path_for};
pub use discovery::{
    declared_properties, engine_count, model_xml_for, output_properties, referenced_paths,
    written_paths,
};
pub use mirror::{
    ENGINE_MIRROR, engine_mirror_seeds, engine_mirror_target, engine_mirror_value,
    engine_source_paths,
};
pub use process::Jsbsim;
pub use root::{prepare_root, root_dir};

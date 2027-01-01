//! # Workarounds (quarantine)
//!
//! Everything here exists because **JSBSim or the aircraft data does not
//! behave**, not because the mechanism needs it. Each module carries its ID from
//! `docs/compat-ledger.md`, the measurement behind it, and the condition under
//! which it can be deleted.
//!
//! Rule (ADR 0004 §5): no workaround outside this directory, and no module here
//! may grow a second mechanism.
//!
//! | ID | module | removed when |
//! |---|---|---|
//! | JS-01 | [`learn`] | FG's Nasal creates the properties (`docs/backlog.md` §3) or the FDM runs in-process (ADR 0002) |
//! | JS-02 | [`rewrite`] | the model can be given streams without dropping its own `<output>` |
//! | JS-03 | [`unrunnable`] | JS-01 is gone and the diagnosis is one cheap check |
//! | JS-10 | [`nofpe`] | in-process physics (ADR 0002) or JSBSim stops enabling FP traps in `main()` |
//! | JS-11 | [`ground`] | in-process physics with FlightGear's ground callback (ADR 0002) |

pub(super) mod ground;
pub(super) mod learn;
pub(crate) mod nofpe;
pub(super) mod rewrite;
pub(super) mod unrunnable;

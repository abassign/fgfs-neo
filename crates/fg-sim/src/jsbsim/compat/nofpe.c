/*
 * JS-10 — floating-point traps of the stand-alone JSBSim binary.
 *
 * FlightGear's embedded JSBSim never runs JSBSim's main(), so it never enables
 * FE_DIVBYZERO/FE_INVALID traps; the stand-alone binary does (JSBSim.cpp:286).
 * Aircraft systems routinely evaluate invalid arithmetic at rest (c172p
 * hydrodynamics: sin(HUGE_VAL) when the transverse wave length is 0), which
 * kills the FDM process with SIGFPE instead of letting the NaN propagate as in
 * FlightGear. This shim makes feenableexcept a no-op in the child process, so
 * the CPU keeps IEEE's default masked behaviour (see docs/compat-ledger.md).
 */
int feenableexcept(int excepts) {
    (void)excepts;
    return 0;
}

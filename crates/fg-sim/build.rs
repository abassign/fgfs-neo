//! Build the tiny `feenableexcept` shim (JS-10) used with the stand-alone
//! JSBSim binary on Linux (see `src/jsbsim/compat/nofpe.c`).

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src/jsbsim/compat/nofpe.c");
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let so = out.join("libfg_nofpe.so");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        // Not used outside Linux (`process.rs` only preloads it there).
        std::fs::write(&so, b"").expect("placeholder");
        return;
    }
    let cc = env::var("CC").unwrap_or_else(|_| "cc".to_string());
    let status = Command::new(&cc)
        .args(["-shared", "-fPIC", "-O2", "-o"])
        .arg(&so)
        .arg("src/jsbsim/compat/nofpe.c")
        .status()
        .unwrap_or_else(|e| panic!("cannot run {cc} for the JS-10 shim: {e}"));
    assert!(
        status.success(),
        "compiling src/jsbsim/compat/nofpe.c failed ({status})"
    );
}

//! # JS-10: the stand-alone JSBSim enables floating-point traps FlightGear
//! never enables
//!
//! **Workaround.** FlightGear runs JSBSim as a library inside its own process
//! (`src/Main/bootstrap.cxx` installs a SIGFPE handler; `JSBSim.cpp`'s `main()`
//! never runs), while the stand-alone binary we spawn calls
//! `feenableexcept(FE_DIVBYZERO | FE_INVALID)`. Aircraft systems evaluate
//! invalid arithmetic at rest: the c172p hydrodynamics computes
//! `sin(HUGE_VAL)` when the wave length is 0 (`sin(2π·L / 0)`), which in
//! FlightGear yields NaN and is ignored, and in the stand-alone process dies
//! with SIGFPE before the first frame.
//!
//! The shim is a one-function shared library (`nofpe.c`, built by `build.rs`)
//! overwriting `feenableexcept` with a no-op; we write it into the cache and
//! preload it into the JSBSim child ([`preload`]). IEEE's default masked
//! behaviour is exactly what FlightGear's physics uses.
//!
//! Verified by: `the_shim_is_materialized`.
//!
//! Removal condition: the in-process physics (ADR 0002) or JSBSim stops
//! enabling floating-point traps in `main()`.

use std::path::{Path, PathBuf};

/// The compiled shim (ELF, Linux only), embedded at build time.
pub(crate) const SHIM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/libfg_nofpe.so"));

/// Write the shim into `cache` (if needed) and return its path for
/// `LD_PRELOAD`; `None` outside Linux.
pub(crate) fn preload(cache: &Path) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") || SHIM.is_empty() {
        return None;
    }
    let path = cache.join("libfg-nofpe.so");
    let needs_write = std::fs::read(&path).map_or(true, |old| old != SHIM);
    if needs_write {
        std::fs::create_dir_all(cache).ok()?;
        std::fs::write(&path, SHIM).ok()?;
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shim_is_materialized() {
        if !cfg!(target_os = "linux") {
            return;
        }
        let dir = std::env::temp_dir().join(format!("fg-nofpe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = preload(&dir).expect("shim path");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..4], b"\x7fELF");
        assert!(bytes.len() > 1000);
        // Second call leaves the same file.
        assert_eq!(preload(&dir), Some(path.clone()));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

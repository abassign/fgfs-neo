//! # JS-03: the "cannot run stand-alone" note
//!
//! **Workaround.** When the learning loop (JS-01) proves a model needs
//! FlightGear's tree, the verdict is cached so the next render does not pay ~25 s
//! of failed launches. The note is keyed on the model file's size and mtime
//! **and its path**: two copies of the same XML (`G91-R1B_HD` and its `-backup`)
//! must not silence each other.
//!
//! Verified by: `the_unrunnable_note_is_per_model_path`.
//!
//! Removal condition: JS-01 gone and the diagnosis is a single cheap check.

use std::path::{Path, PathBuf};

use super::super::config::Config;
use super::super::os::{cache_root, sanitize};

/// Cache note for a model that cannot run on its own, keyed on the model file's
/// size and mtime (a new or edited model is tried again) **and on its path**:
/// two copies of the same XML (`G91-R1B_HD` and `G91-R1B_HD-backup`) have the
/// same size, mtime and FDM name, and the verdict of one must not silence the
/// other.
fn unrunnable_path(cfg: &Config) -> PathBuf {
    cache_root().join(format!(
        "{}-{}-{}-unrunnable.txt",
        sanitize(&cfg.aircraft_name),
        cfg.fdm_port,
        path_tag(&cfg.model_xml)
    ))
}

/// Short, stable fingerprint of a path (FNV-1a, 32 bit, hex) — it only has to
/// keep cache files apart, so `DefaultHasher`'s version-to-version instability
/// is not worth it.
fn path_tag(path: &Path) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{hash:08x}")
}

fn model_stamp(cfg: &Config) -> String {
    std::fs::metadata(&cfg.model_xml)
        .map(|m| {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{}-{mtime}", m.len())
        })
        .unwrap_or_default()
}

pub(super) fn read_unrunnable(cfg: &Config) -> Option<String> {
    let text = std::fs::read_to_string(unrunnable_path(cfg)).ok()?;
    let (stamp, reason) = text.split_once('\n')?;
    (stamp.trim() == model_stamp(cfg)).then(|| reason.trim().to_string())
}

pub(super) fn save_unrunnable(cfg: &Config, reason: &str) {
    let path = unrunnable_path(cfg);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, format!("{}\n{reason}\n", model_stamp(cfg)));
}

pub(super) fn forget_unrunnable(cfg: &Config) {
    let _ = std::fs::remove_file(unrunnable_path(cfg));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsbsim::Initial;
    use crate::jsbsim::test_support::temp_dir;

    /// Two copies of the same FDM XML (same name, size and mtime) must not
    /// share the "cannot run on its own" note: the `-backup` copy was the one
    /// that was tried, the current one has never been.
    #[test]
    fn the_unrunnable_note_is_per_model_path() {
        let dir = temp_dir("unrunnable");
        std::fs::create_dir_all(dir.join("a")).unwrap();
        std::fs::create_dir_all(dir.join("b")).unwrap();
        let write_copy = |sub: &str| {
            let path = dir.join(sub).join("G91-R1B-JSBSim.xml");
            std::fs::write(&path, "<fdm_config></fdm_config>").unwrap();
            path
        };
        let mut cfg = Config {
            binary: PathBuf::from("/bin/true"),
            fgdata: dir.clone(),
            aircraft_dir: dir.join("a"),
            aircraft_name: "G91-R1B".into(),
            model_xml: write_copy("a"),
            initial: Initial::parked(47.0, 11.0, 500.0, 80.0),
            seed: Vec::new(),
            glue_inputs: Vec::new(),
            glue_aliases: Vec::new(),
            fdm_port: 6610,
            ctrl_port: 6611,
            rate_hz: 128,
            integration_hz: 256,
            stream_port: 5513,
            stream_paths: Vec::new(),
            streams: Vec::new(),
        };
        save_unrunnable(&cfg, "properties only FlightGear creates");
        assert!(read_unrunnable(&cfg).is_some());
        // Same bytes and the same stamp, different folder: never tried.
        cfg.model_xml = write_copy("b");
        assert_eq!(read_unrunnable(&cfg), None);
        let _ = std::fs::remove_file(unrunnable_path(&cfg));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

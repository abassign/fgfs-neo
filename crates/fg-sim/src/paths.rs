//! Where FlightGear lives — the inputs that are **not** in this repository.
//!
//! This workspace contains the renderer only: FlightGear's data tree, its build
//! (the `JSBSim` binary, `decode_binobj`) and the aircraft models are external
//! inputs. Their paths are resolved **at run time**: a compile-time path
//! (`env!("CARGO_MANIFEST_DIR")`) breaks as soon as the checkout is moved,
//! copied or checked out on another machine (the symlink `new/renderer` →
//! `../fgfs-neo` is exactly such a case: `crates/fgviewer/../../../install`
//! resolves through the symlink target, not through the logical path).
//!
//! Every item is overridable from the environment; the fallbacks only guess the
//! layouts used so far. First match wins.
//!
//! | item | env | fallback |
//! |---|---|---|
//! | install prefix | `FG_PREFIX` | parent of `FG_ROOT`, then the guesses below |
//! | data tree (`fgdata`) | `FG_ROOT` | `<prefix>/fgdata` |
//! | `JSBSim` binary | `JSBSIM` | `<prefix>/bin/JSBSim` |
//! | `decode_binobj` | `DECODE` | `<tree>/build/simgear/simgear/io/decode_binobj` |
//! | FlightGear working tree | `FG_TREE` | `<prefix>/../..` |
//!
//! The prefix (`…/install/flightgear`) is guessed from, in order: `FG_PREFIX`;
//! the parent of `FG_ROOT`; the repository root — `<repo>/../install/…` and
//! `<repo>/../new/install/…`; the same two relative to the current directory;
//! and finally `~/fgfs/new/install/flightgear`. That covers both layouts we
//! use: the renderer inside the FlightGear tree (`new/renderer` → `../fgfs-neo`)
//! and a standalone checkout next to it.

use std::path::{Path, PathBuf};

/// FlightGear install prefix (`…/install/flightgear`), if one exists.
pub fn fg_prefix() -> Option<PathBuf> {
    candidates().into_iter().find(|p| p.is_dir()).map(canonical)
}

/// FlightGear data tree (`fgdata`).
pub fn fgdata() -> Option<PathBuf> {
    find_in_prefix(env_path("FG_ROOT").as_deref(), "fgdata", Kind::Dir)
}

/// The `JSBSim` binary FlightGear ships (`<prefix>/bin/JSBSim`). It is the C++
/// FDM run as a child process, not a Rust port (see [`crate::jsbsim`]).
pub fn jsbsim_binary() -> Option<PathBuf> {
    find_in_prefix(env_path("JSBSIM").as_deref(), "bin/JSBSim", Kind::File)
}

/// SimGear's `decode_binobj` (WS2 `.btg` tiles → OBJ), built inside the
/// FlightGear working tree.
pub fn decode_binobj() -> Option<PathBuf> {
    if let Some(path) = env_path("DECODE") {
        return Some(canonical(path));
    }
    let path = fg_tree()?.join("build/simgear/simgear/io/decode_binobj");
    path.is_file().then(|| canonical(path))
}

/// The FlightGear working tree (`new/`): sources, build, `install/`. Home of the
/// FG-side scripts the launcher starts (`run_fgfs.sh`, `test/`).
pub fn fg_tree() -> Option<PathBuf> {
    if let Some(dir) = env_path("FG_TREE") {
        if dir.is_dir() {
            return Some(canonical(dir));
        }
    }
    // `…/install/flightgear` → `…/install` → the tree.
    let from_prefix = candidates()
        .into_iter()
        .filter_map(|prefix| prefix.parent()?.parent().map(Path::to_path_buf))
        .find(|tree| tree.join("install/flightgear").is_dir());
    if from_prefix.is_some() {
        return from_prefix.map(canonical);
    }
    let guess = home()?.join("fgfs/new");
    guess.is_dir().then(|| canonical(guess))
}

/// FlightGear scenery roots, in load order (earlier wins for a tile/orthophoto).
///
/// `FG_SCENERY` (colon-separated, FG's own `--fg-scenery` env) when set;
/// otherwise the folders this project uses: `~/fgfs-scenery/photoscenery`
/// (the satellite orthophotos), `~/.fgfs/TerraSync` (terrain STG/BTG),
/// `~/fgfs-scenery` (a parent the loader expands) and `$FG_ROOT/Scenery`.
/// Only existing directories are returned; an empty list means the world has
/// to be given explicitly with `--scenery`.
pub fn scenery_roots() -> Vec<PathBuf> {
    if let Ok(list) = std::env::var("FG_SCENERY") {
        let out: Vec<PathBuf> = list
            .split(':')
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| {
                if let Some(rest) = s.strip_prefix("~/")
                    && let Some(home) = home()
                {
                    return home.join(rest);
                }
                PathBuf::from(s)
            })
            .collect();
        if !out.is_empty() {
            return out;
        }
    }
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if p.is_dir() {
            let p = canonical(&p);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    };
    if let Some(home) = home() {
        push(home.join("fgfs-scenery/photoscenery"));
        push(home.join(".fgfs/TerraSync"));
        push(home.join("fgfs-scenery"));
    }
    if let Some(root) = fgdata() {
        push(root.join("Scenery"));
    }
    out
}

/// This repository's root (the Cargo workspace), guessed from the running
/// executable (`<repo>/target/release/fgviewer`), then from the manifest
/// directory, then from the current directory.
pub fn repo_root() -> Option<PathBuf> {
    let looks_like_root =
        |dir: &Path| dir.join("Cargo.toml").is_file() && dir.join("crates").is_dir();
    let from_exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent()?.parent()?.parent().map(Path::to_path_buf))
        .filter(|dir| looks_like_root(dir));
    if from_exe.is_some() {
        return from_exe.map(canonical);
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let from_manifest = [manifest.parent()?.parent()?, manifest]
        .into_iter()
        .find(|dir| looks_like_root(dir));
    from_manifest
        .map(canonical)
        .or_else(|| cwd().filter(|d| looks_like_root(d)))
}

/// Candidate prefixes: what the environment asks for, then the layout guesses.
fn candidates() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(prefix) = env_path("FG_PREFIX") {
        out.push(prefix);
    }
    if let Some(prefix) = env_path("FG_ROOT").and_then(|root| root.parent().map(Path::to_path_buf))
    {
        out.push(prefix);
    }
    for dir in guesses(repo_root().as_deref(), cwd().as_deref(), home().as_deref()) {
        if !out.contains(&dir) {
            out.push(dir);
        }
    }
    out
}

/// The layout guesses, without looking at the environment (so it can be
/// tested): `<repo>/../install/…`, `<repo>/../new/install/…`, the same two
/// relative to the current directory, then `~/fgfs/new/install/flightgear`.
fn guesses(repo: Option<&Path>, cwd: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |dir: PathBuf| {
        if !out.contains(&dir) {
            out.push(dir);
        }
    };
    for base in [repo, cwd].into_iter().flatten() {
        push(base.join("../install/flightgear"));
        push(base.join("../new/install/flightgear"));
    }
    if let Some(home) = home {
        push(home.join("fgfs/new/install/flightgear"));
    }
    out
}

#[derive(Clone, Copy)]
enum Kind {
    File,
    Dir,
}

/// First `<prefix>/<rel>` that exists. An explicit value is honoured even when
/// it does not exist, so the caller's error names the path the user asked for.
fn find_in_prefix(explicit: Option<&Path>, rel: &str, kind: Kind) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(canonical(path));
    }
    candidates()
        .into_iter()
        .map(|prefix| prefix.join(rel))
        .find(|path| match kind {
            Kind::File => path.is_file(),
            Kind::Dir => path.is_dir(),
        })
        .map(canonical)
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from)
}

fn cwd() -> Option<PathBuf> {
    std::env::current_dir().ok()
}

fn home() -> Option<PathBuf> {
    env_path("HOME")
}

/// Absolute, `..`-free path — for logs and error messages.
fn canonical(path: impl AsRef<Path>) -> PathBuf {
    std::fs::canonicalize(path.as_ref()).unwrap_or_else(|_| path.as_ref().to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("fg-sim-paths-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }

        fn mkdir(&self, rel: &str) -> PathBuf {
            let dir = self.0.join(rel);
            fs::create_dir_all(&dir).expect("dirs");
            dir
        }

        fn touch(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
            fs::write(&path, b"x").expect("file");
            path
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Standalone checkout next to the FlightGear tree: `fgfs-neo` and `new/`
    /// are siblings, so the only working guess is `<repo>/../new/install/…`.
    #[test]
    fn standalone_repo_next_to_the_flightgear_tree() {
        let base = Temp::new("standalone");
        let fgdata = base.mkdir("new/install/flightgear/fgdata");
        base.touch("new/install/flightgear/bin/JSBSim");
        base.touch("new/build/simgear/simgear/io/decode_binobj");
        let repo = base.mkdir("repo");
        base.touch("repo/Cargo.toml");

        let found: Vec<PathBuf> = guesses(Some(&repo), Some(&repo), None)
            .into_iter()
            .filter(|p| p.is_dir())
            .collect();
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(canonical(found[0].join("fgdata")), canonical(fgdata));
    }

    /// The renderer inside the FlightGear tree (`new/renderer` → `../fgfs-neo`
    /// symlink): the first guess is `<repo>/../install/flightgear`.
    #[test]
    fn repo_inside_the_flightgear_tree() {
        let base = Temp::new("inside");
        let fgdata = base.mkdir("new/install/flightgear/fgdata");
        let repo = base.mkdir("new/renderer");
        base.touch("new/renderer/Cargo.toml");

        let first = guesses(Some(&repo), Some(&repo), None)
            .into_iter()
            .find(|p| p.is_dir())
            .expect("prefix");
        assert_eq!(canonical(first.join("fgdata")), canonical(fgdata));
    }

    /// The install prefix gives the working tree (`…/install/flightgear` →
    /// `…/install` → `new/`), where the FG-side scripts live.
    #[test]
    fn working_tree_is_the_prefix_grandparent() {
        let base = Temp::new("tree");
        base.mkdir("new/install/flightgear/fgdata");
        base.touch("new/run_fgfs.sh");

        let prefix = base.0.join("new/install/flightgear");
        let tree = prefix.parent().and_then(Path::parent).expect("tree");
        assert_eq!(tree, base.0.join("new"));
        assert!(tree.join("run_fgfs.sh").is_file());
    }

    /// An explicit path is reported as asked, even if it does not exist, so the
    /// error message names what the user typed.
    #[test]
    fn explicit_path_is_kept_when_missing() {
        let asked = PathBuf::from("/nonexistent/bin/JSBSim");
        assert_eq!(
            find_in_prefix(Some(&asked), "bin/JSBSim", Kind::File).as_deref(),
            Some(asked.as_path())
        );
    }
}

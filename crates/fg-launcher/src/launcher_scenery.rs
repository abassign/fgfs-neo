//! # Mechanism: resolve the FlightGear scenery roots for the launcher
//!
//! The launcher hands the viewer every root as `--scenery`: the terrain comes
//! from a root with `Terrain/` (TerraSync), the satellite orthophotos from a
//! root with `Orthophotos/` (`~/fgfs-scenery/photoscenery`); `fgviewer` expands
//! parent folders itself. This module only decides whether there is any
//! terrain at all: without it the viewer would error, and the launcher falls
//! back to the single pre-decoded OBJ tile.
//!
//! Contract: `terrain_root_of(&roots)` is the first root (or `Scenery` /
//! `TerraSync` / `photoscenery` sub-root) that contains a `Terrain/` folder.

use std::path::PathBuf;

pub fn terrain_root_of(roots: &[PathBuf]) -> Option<PathBuf> {
    for root in roots {
        for candidate in [
            root.clone(),
            root.join("Scenery"),
            root.join("TerraSync"),
            root.join("photoscenery"),
        ] {
            if candidate.join("Terrain").is_dir() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_terrain_in_a_root_or_its_scenery_subfolder() {
        let dir = std::env::temp_dir().join(format!("fglauncher-scenery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let direct = dir.join("a");
        let nested = dir.join("b/TerraSync");
        std::fs::create_dir_all(direct.join("Terrain")).unwrap();
        std::fs::create_dir_all(nested.join("Terrain")).unwrap();
        let roots = vec![dir.join("none"), direct.clone(), nested.clone()];
        assert_eq!(terrain_root_of(&roots), Some(direct));
        assert_eq!(terrain_root_of(&roots[..1]), None);
        // The maintainer's `fgfs-scenery/photoscenery` has no Terrain: not a
        // terrain root (the viewer still gets the Orthophotos from it).
        let photo = dir.join("photo/Orthophotos");
        std::fs::create_dir_all(&photo).unwrap();
        assert_eq!(terrain_root_of(&[dir.join("photo")]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

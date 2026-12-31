//! FlightGear material library: material name -> base texture.
//!
//! Terrain (BTG) triangles carry a material *name* (decoded by `decode_binobj`
//! as `# usemtl <name>`), while the actual image lives in `fgdata/Textures`
//! and is referenced by the material definitions under `fgdata/Materials`:
//!
//! ```xml
//! <material>
//!   <name>Grass</name>
//!   <texture-set><texture>Terrain/airport-grass-summer.png</texture></texture-set>
//! </material>
//! ```
//!
//! This module builds the name -> texture map. FG's full material system
//! (slots, overlays, grain, gradients) is much bigger; for the base colour we
//! only need the first texture of the set. Regional files win over `base/`
//! and `dds/` ones, matching FG's load order.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Context;

/// Texture of a material plus the ground size of one texel tile (metres).
#[derive(Debug, Clone)]
pub struct MaterialTexture {
    pub texture: PathBuf,
    pub xsize: f32,
    pub ysize: f32,
    /// `<wrapu>/<wrapv>` (default true); decals use clamp.
    pub wrap: bool,
}

/// Tree-list material parameters (`<tree-texture>`, varieties, size).
#[derive(Debug, Clone)]
pub struct TreeTexture {
    pub texture: PathBuf,
    pub varieties: f32,
    pub height_m: f32,
    pub width_m: f32,
    pub range_m: f32,
}

#[derive(Debug, Default, Clone)]
pub struct MaterialLibrary {
    textures: HashMap<String, MaterialTexture>,
    trees: HashMap<String, TreeTexture>,
    /// How many definitions were seen (diagnostics).
    pub definitions: usize,
}

impl MaterialLibrary {
    /// Parse `Materials/**/*.xml`. Region files are all loaded unless a
    /// position is given, in which case only the matching region is used
    /// (FG picks the region from the aircraft position; loading all of them
    /// lets the last one win, e.g. California grass at LOWI).
    pub fn load_at(fgdata: &Path, lat_deg: f64, lon_deg: f64) -> anyhow::Result<Self> {
        Self::load_inner(fgdata, Some((lat_deg, lon_deg)))
    }

    /// Parse every `*.xml` under `<fgdata>/Materials` (recursively).
    pub fn load(fgdata: &Path) -> anyhow::Result<Self> {
        Self::load_inner(fgdata, None)
    }

    fn load_inner(fgdata: &Path, position: Option<(f64, f64)>) -> anyhow::Result<Self> {
        let dir = fgdata.join("Materials");
        if !dir.is_dir() {
            anyhow::bail!("cartella Materials non trovata: {}", dir.display());
        }
        let mut files = Vec::new();
        collect_xml(&dir, &mut files)?;
        // base/dds first, regions last: later definitions override earlier ones.
        files.sort_by_key(|p| priority(p));

        let mut lib = Self::default();
        for file in files {
            if file.to_string_lossy().contains("/regions/") {
                if let Some((lat, lon)) = position {
                    if !region_contains(&file, lat, lon) {
                        continue;
                    }
                }
            }
            lib.load_file(&file, fgdata);
        }
        log::info!(
            "materiali: {} definizioni, {} con texture",
            lib.definitions,
            lib.textures.len()
        );
        Ok(lib)
    }

    fn load_file(&mut self, file: &Path, fgdata: &Path) {
        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };
        let Ok(doc) = roxmltree::Document::parse(&text) else {
            log::debug!("materiali: XML non valido: {}", file.display());
            return;
        };
        for mat in doc
            .descendants()
            .filter(|n| n.is_element() && n.has_tag_name("material"))
        {
            self.definitions += 1;
            let names: Vec<&str> = mat
                .children()
                .filter(|n| n.is_element() && n.has_tag_name("name"))
                .filter_map(|n| n.text())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if names.is_empty() {
                continue;
            }
            // First `<texture>` of `<texture-set>`, else a direct `<texture>`.
            let tex = mat
                .children()
                .find(|n| n.is_element() && n.has_tag_name("texture-set"))
                .and_then(|set| {
                    set.children()
                        .find(|n| n.is_element() && n.has_tag_name("texture"))
                })
                .or_else(|| {
                    mat.children()
                        .find(|n| n.is_element() && n.has_tag_name("texture"))
                })
                .and_then(|n| n.text())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            // Tree-list materials (`TREE_LIST <file> <material>`): keep the
            // atlas and parameters even when there is no terrain texture set.
            let tree_tex = mat
                .children()
                .find(|n| n.is_element() && n.has_tag_name("tree-texture"))
                .and_then(|n| n.text())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            if let Some(tt) = tree_tex
                && let Some(path) = resolve_texture(fgdata, tt)
            {
                let tnum = |tag: &str, default: f32| -> f32 {
                    mat.children()
                        .find(|n| n.is_element() && n.has_tag_name(tag))
                        .and_then(|n| n.text())
                        .and_then(|t| t.trim().parse::<f32>().ok())
                        .unwrap_or(default)
                };
                let entry = TreeTexture {
                    texture: path,
                    varieties: tnum("tree-varieties", 8.0).max(1.0),
                    height_m: tnum("tree-height-m", 25.0).max(1.0),
                    width_m: tnum("tree-width-m", 15.0).max(1.0),
                    range_m: tnum("tree-range-m", 20000.0).max(50.0),
                };
                for name in &names {
                    self.trees.insert((*name).to_string(), entry.clone());
                }
            }
            let Some(tex) = tex else { continue };
            let Some(path) = resolve_texture(fgdata, tex) else {
                log::debug!("materiali: texture non trovata per {names:?}: {tex}");
                continue;
            };
            // `<xsize>/<ysize>`: metres covered by one repeat of the texture.
            let size = |tag: &str| -> f32 {
                mat.children()
                    .find(|n| n.is_element() && n.has_tag_name(tag))
                    .and_then(|n| n.text())
                    .and_then(|t| t.trim().parse::<f32>().ok())
                    .unwrap_or(256.0)
            };
            let wrap_flag = |tag: &str| -> bool {
                mat.children()
                    .find(|n| n.is_element() && n.has_tag_name(tag))
                    .and_then(|n| n.text())
                    .map(|t| !t.trim().eq_ignore_ascii_case("false"))
                    .unwrap_or(true)
            };
            let entry = MaterialTexture {
                texture: path,
                xsize: size("xsize").max(1.0),
                ysize: size("ysize").max(1.0),
                wrap: wrap_flag("wrapu") && wrap_flag("wrapv"),
            };
            for name in names {
                self.textures.insert(name.to_string(), entry.clone());
            }
        }
    }

    pub fn texture(&self, material: &str) -> Option<&MaterialTexture> {
        self.textures.get(material)
    }

    /// Tree-list material (`<tree-texture>`, `<tree-varieties>`, sizes).
    pub fn tree(&self, material: &str) -> Option<&TreeTexture> {
        self.trees.get(material)
    }

    /// Fallback tree material when a region did not define one.
    pub fn default_tree(fgdata: &Path) -> Option<TreeTexture> {
        let png = fgdata.join("Textures/Trees/deciduous-alt.png");
        png.is_file().then_some(TreeTexture {
            texture: png,
            varieties: 8.0,
            height_m: 25.0,
            width_m: 15.0,
            range_m: 20000.0,
        })
    }

    pub fn len(&self) -> usize {
        self.textures.len()
    }

    pub fn is_empty(&self) -> bool {
        self.textures.is_empty()
    }
}

/// `base/` and `dds/` give way to everything else, `regions/` wins.
fn priority(path: &Path) -> u8 {
    let s = path.to_string_lossy();
    if s.contains("/regions/") {
        3
    } else if s.contains("/default/") {
        2
    } else if s.contains("/dds/") {
        1
    } else {
        0
    }
}

/// True if any `<area>` of the region file contains the position.
fn region_contains(file: &Path, lat: f64, lon: f64) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else {
        return false;
    };
    let Ok(doc) = roxmltree::Document::parse(&text) else {
        return false;
    };
    doc.descendants()
        .filter(|n| n.is_element() && n.has_tag_name("area"))
        .any(|area| {
            let get = |tag: &str| -> Option<f64> {
                area.children()
                    .find(|n| n.is_element() && n.has_tag_name(tag))
                    .and_then(|n| n.text())
                    .and_then(|t| t.trim().parse::<f64>().ok())
            };
            match (get("lat1"), get("lat2"), get("lon1"), get("lon2")) {
                (Some(lat1), Some(lat2), Some(lon1), Some(lon2)) => {
                    lat >= lat1 && lat <= lat2 && lon >= lon1 && lon <= lon2
                }
                _ => false,
            }
        })
}

fn collect_xml(dir: &Path, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(dir).with_context(|| format!("lettura {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_xml(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("xml") {
            out.push(path);
        }
    }
    Ok(())
}

fn resolve_texture(fgdata: &Path, tex: &str) -> Option<PathBuf> {
    let tex = tex.replace('\\', "/");
    let direct = fgdata.join(&tex);
    let candidate = if direct.is_file() {
        direct
    } else {
        fgdata.join("Textures").join(&tex)
    };
    with_png(candidate)
}

/// Prefer the PNG sibling of a `.dds` (no block decoder needed).
fn with_png(path: PathBuf) -> Option<PathBuf> {
    let is_dds = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dds"));
    if is_dds {
        let png = path.with_extension("png");
        if png.is_file() {
            return Some(png);
        }
    }
    path.is_file().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_prefers_regions() {
        assert!(priority(Path::new("a/regions/x.xml")) > priority(Path::new("a/base/x.xml")));
        assert!(priority(Path::new("a/dds/x.xml")) > priority(Path::new("a/x.xml")));
        assert!(priority(Path::new("a/default/x.xml")) > priority(Path::new("a/dds/x.xml")));
    }

    #[test]
    fn resolve_uses_textures_dir() {
        let dir = std::env::temp_dir().join(format!("fgmat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Textures/Runway")).unwrap();
        let png = dir.join("Textures/Runway/line.png");
        std::fs::write(&png, b"x").unwrap();
        assert_eq!(resolve_texture(&dir, "Runway/line.png"), Some(png));
        assert_eq!(resolve_texture(&dir, "Runway/missing.png"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

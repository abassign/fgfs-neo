//! # Mechanism: livery catalogs and the livery cache directory from the tree
//!
//! The G91 declares its liveries under `/sim/G91/liveries` (`livery[n]` list,
//! `Models/G91_Params.xml`); standard aircraft use `<texture-prop>` instead
//! (C71). `canvas_layers` reads the active livery's base/dirt/symbol records
//! as `set_livery.nas` builds them; the generated PNGs are cached under
//! `assets/cache/livery`.
//!
//! Contract: read-only on the property tree; paths are returned as strings
//! exactly as the tree stores them (`Aircraft/...` / `Models/...`).

use fg_props::Tree;

pub fn livery_catalogs(tree: &Tree) -> Vec<String> {
    let mut out = Vec::new();
    let Some(sim) = tree.get_node("/sim") else {
        return out;
    };
    for child in tree.children(sim, None) {
        let base = tree.path_of(child);
        let Some(liveries) = tree.get_node(&format!("{base}/liveries")) else {
            continue;
        };
        // `livery[1]`, `livery[2]`, ...: no element at index 0.
        if !tree.children(liveries, Some("livery")).is_empty() {
            out.push(format!("{base}/liveries"));
        }
    }
    out
}

/// The Canvas layers of one side of a G91 livery, as `set_livery.nas` builds
/// them: base image, optional dirt (`dirty_set`) and the symbol records.
pub fn canvas_layers(tree: &Tree, suffix: &str) -> fg_assets::livery::CanvasLayers {
    let get = |path: &str| tree.get_text(path).map(|t| t.to_string());
    let symbols = (1..=5)
        .filter_map(|i| get(&format!("/sim/G91/liveries/active/symbol_{i:02}")))
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>();
    fg_assets::livery::CanvasLayers {
        base: get(&format!("/sim/G91/liveries/active/livery_{suffix}")),
        dirty: get(&format!("/sim/G91/liveries/active/dirty_{suffix}")),
        dirty_set: tree.get_number("/sim/G91/liveries/active/dirty_set", 0.0) != 0.0,
        symbols_dir: get("/sim/G91/liveries/active/symbols_path"),
        symbols,
    }
}

/// Cache of the generated liveries (`assets/cache/livery`, gitignored).
pub fn cache_dir() -> std::path::PathBuf {
    let base = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let direct = base.join("assets/cache/livery");
    if base.join("crates").is_dir() {
        direct
    } else {
        base.join("renderer/assets/cache/livery")
    }
}

/// Decode a livery source image: DDS through `fg-render`'s decoder (the G91's
/// liveries are DXT1/DXT5), PNG/JPEG through the `image` crate. `fg-assets`
/// has no DDS decoder, so the binary supplies this to the compositor (C216).
pub fn load_image(path: &std::path::Path) -> anyhow::Result<image::RgbaImage> {
    let is_dds = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("dds"));
    if is_dds {
        return fg_render::dds::decode_file(path).map(fg_render::dds::DdsImage::into_rgba_image);
    }
    image::open(path)
        .map(|img| img.to_rgba8())
        .map_err(anyhow::Error::from)
}

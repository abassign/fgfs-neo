//! # Mechanism: the haze/fog visibility read from FlightGear's weather props
//!
//! The renderer draws distance fog as `1 - exp(-d * fog_density)` blended to
//! the horizon colour (`scene.wgsl`). The density is driven by the **visibility**
//! FlightGear publishes, so the launcher's Meteo tab and a real METAR (and a
//! live FlightGear) change the haze without touching the renderer.
//!
//! Contract (precedence, first positive wins):
//! 1. `/environment/visibility-m` — FG's renderer property (`FGRenderer` reads
//!    it in `Viewer/renderer.cxx`), set by the launcher local weather;
//! 2. `/environment/metar/min-visibility-m` — FG's decoded METAR properties;
//! 3. `/environment/config/boundary/entry[0]/visibility-m` — FG's weather
//!    configuration dialog (local weather);
//! 4. `/environment/metar/data` — raw METAR text, parsed by
//!    `fg_sim::weather::decode_metar`;
//! 5. [`DEFAULT_VISIBILITY_M`] = 55 km, which reproduces the previous fixed
//!    `1/12000` haze with FG's fog constant (no visual change when no weather
//!    is configured).
//!
//! The density mapping is Koschmieder's (`fg_sim::weather::fog_density`).
//! Temperature/dewpoint influence visibility only through the METAR visibility
//! group; the FG climate model (`Environment/climate.cxx`) is not replicated.
//!
//! Verified by: `fg_sim::weather::tests` (METAR parsing and density) and the
//! launcher tests (`weather_props`); this module is the thin property reader.

use fg_props::Tree;
use fg_scene::props::{PropMap, get_number, get_text};
use fg_sim::weather::{self, DEFAULT_VISIBILITY_M};

const VISIBILITY: &str = "/environment/visibility-m";
const METAR_MIN: &str = "/environment/metar/min-visibility-m";
const BOUNDARY: &str = "/environment/config/boundary/entry[0]/visibility-m";
const METAR_DATA: &str = "/environment/metar/data";

fn resolve(
    visibility: Option<f64>,
    metar_min: Option<f64>,
    boundary: Option<f64>,
    metar_data: Option<&str>,
) -> f64 {
    if let Some(v) = visibility.filter(|v| v.is_finite() && *v > 0.0) {
        return v;
    }
    if let Some(v) = metar_min.filter(|v| v.is_finite() && *v > 0.0) {
        return v;
    }
    if let Some(v) = boundary.filter(|v| v.is_finite() && *v > 0.0) {
        return v;
    }
    if let Some(v) = metar_data
        .and_then(weather::visibility_m)
        .filter(|v| *v > 0.0)
    {
        return v;
    }
    DEFAULT_VISIBILITY_M
}

/// Visibility in metres from the property tree (window / live path).
pub fn visibility_from_tree(tree: &Tree) -> f64 {
    let num = |p: &str| {
        let v = tree.get_number(p, f64::NAN);
        v.is_finite().then_some(v)
    };
    let metar = tree.get_text(METAR_DATA).map(|s| s.to_string());
    resolve(
        num(VISIBILITY),
        num(METAR_MIN),
        num(BOUNDARY),
        metar.as_deref(),
    )
}

/// Visibility in metres from the `PropMap` (offscreen `--prop` path).
pub fn visibility_from_map(props: &PropMap) -> f64 {
    let num = |p: &str| {
        let v = get_number(props, p, f64::NAN);
        v.is_finite().then_some(v)
    };
    let metar = get_text(props, METAR_DATA).map(str::to_string);
    resolve(
        num(VISIBILITY),
        num(METAR_MIN),
        num(BOUNDARY),
        metar.as_deref(),
    )
}

/// Fog density for the window frame (`scene.wgsl`).
pub fn density_from_tree(tree: &Tree) -> f32 {
    weather::fog_density(visibility_from_tree(tree))
}

/// Fog density for an offscreen render.
pub fn density_from_map(props: &PropMap) -> f32 {
    weather::fog_density(visibility_from_map(props))
}

/// Apply the weather visibility to an offscreen camera and log it once.
pub fn apply_initial(camera: &mut fg_render::Camera, props: &PropMap) {
    let visibility = visibility_from_map(props);
    camera.fog_density = density_from_map(props);
    log::info!(
        "meteo: visibilità {:.0} m (densità foschia {:.3e})",
        visibility,
        camera.fog_density
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_visibility_wins_and_a_metar_fills_the_gap() {
        let m = "LOWI 281750Z 26004KT 0800 FG 01/01 Q1020";
        assert_eq!(
            resolve(Some(25_000.0), Some(9999.0), Some(10_000.0), Some(m)),
            25_000.0
        );
        assert_eq!(resolve(None, Some(12_000.0), None, Some(m)), 12_000.0);
        assert_eq!(resolve(None, None, Some(8_000.0), Some(m)), 8_000.0);
        assert_eq!(resolve(None, None, None, Some(m)), 800.0);
        assert_eq!(resolve(None, None, None, None), DEFAULT_VISIBILITY_M);
    }
}

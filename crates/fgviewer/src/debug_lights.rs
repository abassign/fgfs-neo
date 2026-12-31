//! Debug tab: the active aircraft `<light>`s, with names and controls.
//!
//! Riferimento: `simgear/scene/model/SGLight.cxx` (i `<light>` dei modelli),
//! `fg-assets/src/lights.rs` (`<dim-factor>` = `simgear::Value`).
//!
//! Contratto:
//! - input: `LiveModel` (luci dichiarate + condizioni) e l'albero delle
//!   proprietà corrente;
//! - output: JSON con `count` (luci accese, stesso filtro di
//!   `aircraft_lights`: dim-factor > 0.001), `declared`, `gain`
//!   (`FG_LIGHT_GAIN`) e `lights` con nome, tipo, intensità raw/effettiva,
//!   espressione del `<dim-factor>`, driver con valore corrente, canali
//!   ambient/diffuse/specular, attenuazione, cono e posizione/direzione;
//! - invarianti: l'elenco coincide con quello passato al renderer; nessuna
//!   modifica all'albero.
//!
//! Test: `entry_reports_name_and_drivers` qui sotto.
//! Non supportato: luci di scena non dell'aereo, colori dinamici (non presenti
//! nel G91).

use fg_assets::lights::{Light, LightKind};
use fg_props::Tree;
use serde_json::{Value, json};

/// JSON for the launcher's Debug tab, one object with the active lights.
pub fn json(live: &fg_assets::live::LiveModel, props: &Tree) -> String {
    let gain = crate::scene_light::gain(props);
    let mut lights = Vec::new();
    for (light, raw) in live.lights(props) {
        if raw > 0.001 {
            lights.push(entry(light, raw, props, gain));
        }
    }
    json!({
        "count": lights.len(),
        "declared": live.light_count(),
        "gain": gain,
        "lights": lights,
    })
    .to_string()
}

fn kind_name(kind: LightKind) -> &'static str {
    match kind {
        LightKind::Point => "point",
        LightKind::Spot => "spot",
        LightKind::Directional => "directional",
        LightKind::Other => "other",
    }
}

fn entry(light: &Light, raw: f32, props: &Tree, gain: f32) -> Value {
    let drivers: Vec<Value> = light
        .property_paths()
        .iter()
        .map(|path| {
            json!({
                "path": path,
                "value": props.get_number(path, 0.0),
            })
        })
        .collect();
    json!({
        "name": light.name.as_str(),
        "type": kind_name(light.kind),
        "intensity": raw,
        "effective": raw * gain,
        "dim_factor": light.dim_factor.describe(),
        "drivers": drivers,
        "ambient": [light.ambient[0], light.ambient[1], light.ambient[2]],
        "diffuse": [light.diffuse[0], light.diffuse[1], light.diffuse[2]],
        "specular": [light.specular[0], light.specular[1], light.specular[2]],
        "attenuation": light.attenuation,
        "spot_exponent": light.spot_exponent,
        "spot_cutoff": light.spot_cutoff,
        "range_m": light.range_m,
        "position": light.position,
        "direction": light.direction,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fg_assets::lights::Value;

    #[test]
    fn entry_reports_name_and_drivers() {
        let light = Light {
            name: "canopy-uv-sx".into(),
            kind: LightKind::Point,
            position: [-2.0, 0.0, 0.9],
            direction: [-1.0, 0.0, 0.0],
            ambient: [0.0, 0.0, 0.0, 1.0],
            diffuse: [0.9, 0.9, 0.9, 1.0],
            specular: [1.0, 1.0, 1.0, 1.0],
            attenuation: [1.0, 0.09, 0.032],
            spot_exponent: 5.0,
            spot_cutoff: 50.0,
            range_m: 1.5,
            dim_factor: Value::constant(0.25),
        };
        let tree = Tree::new();
        let v = entry(&light, 0.25, &tree, 1.5);
        assert_eq!(v["name"], "canopy-uv-sx");
        assert_eq!(v["type"], "point");
        assert!((v["intensity"].as_f64().unwrap() - 0.25).abs() < 1e-6);
        assert!((v["effective"].as_f64().unwrap() - 0.375).abs() < 1e-6);
        assert_eq!(v["dim_factor"], "0.25");
        assert_eq!(v["drivers"].as_array().unwrap().len(), 0);
    }
}

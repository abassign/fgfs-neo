//! `/rendering/scene/*`: the light the aircraft's instruments and lights read.
//!
//! FlightGear's `FGLight` (`src/Time/light.cxx`) ties these properties to the
//! renderer's scene colours, and aircraft data reads them: the G91's ambient and
//! engine-interior lights, the phosphorescence of its gauges, the SFOM
//! collimator's chrome reflection. Without them those scripts got `nil` and died
//! with "nil used in numeric context" (C144).
//!
//! This is a **port of that code**, tables included: same curves, same sRGB
//! encode, same combination — so the values are FG's values, not ours.

use glam::Vec3;

/// Interpolation table: `deg` measured from the zenith (0 = sun overhead).
struct Curve {
    deg: &'static [f32],
    value: &'static [f32],
}

impl Curve {
    fn at(&self, deg: f32) -> f32 {
        if deg <= self.deg[0] {
            return self.value[0];
        }
        for i in 1..self.deg.len() {
            if deg <= self.deg[i] {
                let t = (deg - self.deg[i - 1]) / (self.deg[i] - self.deg[i - 1]);
                return self.value[i - 1] + t * (self.value[i] - self.value[i - 1]);
            }
        }
        self.value[self.value.len() - 1]
    }
}

const AMBIENT: Curve = Curve {
    deg: &[
        0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 85.0, 90.0, 92.0, 95.0, 100.0, 105.0,
        110.0, 115.0, 120.0, 130.0, 140.0, 150.0, 160.0, 170.0, 180.0,
    ],
    value: &[
        0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.42, 0.34, 0.28, 0.2, 0.12, 0.1,
        0.1, 0.1, 0.1, 0.1, 0.1, 0.1, 0.1,
    ],
};

const DIFFUSE: Curve = Curve {
    deg: &[
        0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 85.0, 90.0, 95.0, 100.0, 105.0, 110.0,
        115.0, 120.0, 130.0, 140.0, 150.0, 160.0, 170.0, 180.0,
    ],
    value: &[
        1.0, 1.0, 1.0, 1.0, 1.0, 0.999, 0.995, 0.977, 0.914, 0.849, 0.748, 0.5, 0.28, 0.12, 0.04,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ],
};

const SPECULAR: Curve = Curve {
    deg: &[
        0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 85.0, 90.0, 92.0, 95.0, 100.0, 105.0,
        110.0, 115.0, 120.0, 130.0, 140.0, 150.0, 160.0, 170.0, 180.0,
    ],
    value: &[
        0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.455, 0.315, 0.386, 0.3, 0.2, 0.1, 0.03, 0.0,
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ],
};

const SKY: Curve = Curve {
    deg: &[
        0.0, 10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 85.0, 90.0, 95.0, 100.0, 105.0, 110.0,
        115.0, 120.0, 130.0, 140.0, 150.0, 160.0, 170.0, 180.0,
    ],
    value: &[
        1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.997, 0.989, 0.862, 0.895, 0.806, 0.616, 0.35, 0.2, 0.12,
        0.11, 0.09, 0.08, 0.08, 0.08, 0.08, 0.08, 0.08,
    ],
};

/// linear → sRGB, as the old `gamma_correct_rgb()`.
fn srgb_encode(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// The scene colours of one instant, in FG's units (sRGB encoded, 0..1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneColors {
    pub ambient: [f32; 3],
    pub diffuse: [f32; 3],
    pub specular: [f32; 3],
    pub chrome: [f32; 4],
    /// Angle between the zenith and the sun, radians (`/sim/time/sun-angle-rad`).
    pub sun_angle_rad: f32,
}

impl SceneColors {
    /// FG's `FGLight::updateSceneColors()`, at its default saturation/scattering
    /// and no overcast (the `/rendering/scene/saturation` properties it used are
    /// gone from FG too).
    pub fn from_sun(sun_dir: Vec3) -> Self {
        let sun = if sun_dir.length_squared() > 1e-12 {
            sun_dir.normalize()
        } else {
            Vec3::Z
        };
        // 0 = sun overhead, 180 = below (FG's `_sun_angle` is measured from the
        // zenith).
        let deg = sun.z.clamp(-1.0, 1.0).acos().to_degrees();
        let ambient = AMBIENT.at(deg);
        let diffuse = DIFFUSE.at(deg);
        let specular = SPECULAR.at(deg);
        let sky_brightness = SKY.at(deg);

        let base_sky = Vec3::new(0.31, 0.43, 0.69);
        let base_fog = Vec3::new(0.63, 0.72, 0.88);
        let one = Vec3::ONE;

        let fog = base_fog * (sky_brightness * sky_brightness);
        let sky = (base_sky + (one - base_sky) * 0.0) * sky_brightness;
        let ambient_color = fog * ambient;
        let diffuse_color = sky * diffuse;
        let specular_color = Vec3::new(1.0, 0.98, 0.92) * specular;
        // The "chrome light" is what the instruments (the SFOM reticle) read.
        let chrome = ambient_color * 0.4 + diffuse_color;

        let enc = |c: Vec3| [srgb_encode(c.x), srgb_encode(c.y), srgb_encode(c.z)];
        SceneColors {
            ambient: enc(ambient_color),
            diffuse: enc(diffuse_color),
            specular: enc(specular_color),
            chrome: [
                srgb_encode(chrome.x),
                srgb_encode(chrome.y),
                srgb_encode(chrome.z),
                1.0,
            ],
            sun_angle_rad: deg.to_radians(),
        }
    }

    /// The properties FG ties in `FGLight::bind()`.
    pub fn props(&self) -> Vec<(&'static str, f32)> {
        let a = self.ambient;
        let d = self.diffuse;
        let s = self.specular;
        let c = self.chrome;
        vec![
            ("/rendering/scene/ambient/red", a[0]),
            ("/rendering/scene/ambient/green", a[1]),
            ("/rendering/scene/ambient/blue", a[2]),
            ("/rendering/scene/diffuse/red", d[0]),
            ("/rendering/scene/diffuse/green", d[1]),
            ("/rendering/scene/diffuse/blue", d[2]),
            ("/rendering/scene/specular/red", s[0]),
            ("/rendering/scene/specular/green", s[1]),
            ("/rendering/scene/specular/blue", s[2]),
            ("/rendering/scene/chrome-light/red", c[0]),
            ("/rendering/scene/chrome-light/green", c[1]),
            ("/rendering/scene/chrome-light/blue", c[2]),
            ("/rendering/scene/chrome-light/alpha", c[3]),
            ("/sim/time/sun-angle-rad", self.sun_angle_rad),
        ]
    }
}

/// Personal scale for the aircraft `<light>` intensities: the G91 data is too
/// bright in the HDR chain, so the standard value is 0.35 (C185).
/// Live-adjustable from the Debug tab (`/sim/rendering/aircraft-light-gain`);
/// `FG_LIGHT_GAIN` still overrides it for benchmarks/probes.
pub const LIGHT_GAIN_PATH: &str = "/sim/rendering/aircraft-light-gain";
pub const DEFAULT_LIGHT_GAIN: f32 = 0.35;

/// Visual sensitivity in EV stops (log2 exposure): +1 doubles the radiance,
/// -1 halves it. Live-adjustable from the launcher's Debug tab and persisted in
/// `launcher-memory.json` (`options.exposure_ev`, C208).
pub const EXPOSURE_EV_PATH: &str = "/sim/rendering/exposure-ev";
pub const DEFAULT_EXPOSURE_EV: f32 = 0.0;

/// Colour and density of the emitted night light (C231): the six
/// `/sim/rendering/osm/night/*` sliders, read live every frame.
pub fn night_light(props: &fg_props::Tree) -> [f32; 3] {
    let opts = fg_assets::osm::OsmOptions::from_tree(props);
    fg_assets::osm_night::light_color(&opts)
}

pub fn exposure_ev(props: &fg_props::Tree) -> f32 {
    props
        .get_number(EXPOSURE_EV_PATH, f64::from(DEFAULT_EXPOSURE_EV))
        .clamp(-8.0, 8.0) as f32
}

pub fn gain(props: &fg_props::Tree) -> f32 {
    if let Some(v) = std::env::var("FG_LIGHT_GAIN")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
    {
        return v;
    }
    props.get_number(LIGHT_GAIN_PATH, f64::from(DEFAULT_LIGHT_GAIN)) as f32
}

/// Converte le luci dell'aereo (`<light>` negli XML, C78) in luci di scena per
/// il renderer (C79). `range` limita l'effetto: oltre 1/(c+l·d+q·d²) è < 1/255.
pub fn aircraft_lights(
    live: &fg_assets::live::LiveModel,
    props: &fg_props::Tree,
    sun_intensity: f32,
) -> Vec<fg_scene::Light> {
    live.lights(props)
        .into_iter()
        .filter(|(_, intensity)| *intensity > 0.001)
        .map(|(light, intensity)| {
            let [c, l, q] = light.attenuation;
            // `<range-m>` dichiarato vince; altrimenti la distanza alla quale
            // l'attenuazione OSG scende sotto 1/255.
            let range = if light.range_m > 0.0 {
                light.range_m
            } else if q > 1e-6 {
                ((-l + (l * l + 4.0 * q * 255.0).sqrt()) / (2.0 * q)).max(1.0)
            } else if l > 1e-6 {
                ((255.0 - c) / l).max(1.0)
            } else {
                1.0e4
            };
            fg_scene::Light {
                position: light.position,
                // FG's legacy channels, kept separate: `ambient` is uniform,
                // `diffuse` follows N·L, `specular` is the highlight — the G91's
                // `canopy-ambient-gray-specular` is a specular-only light and
                // summing the channels made it invisible (C181).
                ambient: [light.ambient[0], light.ambient[1], light.ambient[2]],
                diffuse: [light.diffuse[0], light.diffuse[1], light.diffuse[2]],
                specular: [light.specular[0], light.specular[1], light.specular[2]],
                // le luci degli aerei sono "forti": si scalano con l'intensità
                // della luce solare così di giorno non bruciano la scena
                // `FG_LIGHT_GAIN` = sonda/moltiplicatore per tarare i valori
                // dei `<light>` (in FG la scala dipende dall'effetto che li usa).
                intensity: intensity * sun_intensity.max(0.05) * gain(props),
                direction: light.direction,
                attenuation: light.attenuation,
                spot: light.kind == fg_assets::lights::LightKind::Spot,
                spot_exponent: light.spot_exponent,
                spot_cutoff_cos: light.spot_cutoff_cos(),
                range,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noon_and_night_are_the_values_of_fg() {
        // Sun overhead: ambient 0.5, full diffuse, sky at its brightest.
        let noon = SceneColors::from_sun(Vec3::Z);
        assert!((noon.sun_angle_rad).abs() < 1e-6, "sole allo zenit");
        assert!(noon.ambient[0] > 0.5, "ambient sRGB di 0.5*0.88 lineare");
        assert!(noon.diffuse[0] > 0.5, "diffuse pieno a mezzogiorno");
        assert!(
            noon.diffuse[2] > noon.diffuse[0],
            "il cielo è blu: blu > rosso"
        );
        // Below the horizon: the curves sit at their floor (0.1) and there is no
        // diffuse or specular light at all.
        let night = SceneColors::from_sun(-Vec3::Z);
        assert!((night.sun_angle_rad - std::f32::consts::PI).abs() < 1e-6);
        assert_eq!(night.diffuse, [0.0, 0.0, 0.0], "niente luce diretta");
        assert_eq!(night.specular, [0.0, 0.0, 0.0]);
        assert!(night.ambient[0] > 0.0, "un minimo di ambiente resta");
        assert!(night.ambient[0] < noon.ambient[0]);
    }

    #[test]
    fn the_curves_are_monotone_where_fg_is() {
        // The tables come from FG; the property that matters for the aircraft is
        // the direction of the change between noon and sunset.
        let a = SceneColors::from_sun(Vec3::new(0.0, 0.0, 1.0));
        let b = SceneColors::from_sun(Vec3::new(1.0, 0.0, 0.1).normalize());
        assert!(b.diffuse[0] < a.diffuse[0], "diffuse scende al tramonto");
        assert!(b.ambient[0] < a.ambient[0], "ambient scende al tramonto");
        // The properties are the ones `FGLight::bind()` publishes.
        let props = a.props();
        assert_eq!(props.len(), 14);
        assert!(
            props
                .iter()
                .any(|(p, _)| *p == "/rendering/scene/ambient/red")
        );
        assert!(props.iter().any(|(p, _)| *p == "/sim/time/sun-angle-rad"));
    }

    #[test]
    fn visual_sensitivity_is_a_logarithmic_ev_parameter() {
        let mut props = fg_props::Tree::new();
        assert_eq!(exposure_ev(&props), 0.0);
        props.set(EXPOSURE_EV_PATH, fg_props::PropValue::Float(1.5));
        assert_eq!(exposure_ev(&props), 1.5);
        props.set(EXPOSURE_EV_PATH, fg_props::PropValue::Float(99.0));
        assert_eq!(exposure_ev(&props), 8.0, "clamped");
    }
}

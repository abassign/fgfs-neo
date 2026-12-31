//! # Mechanism: the aircraft `<light>` list that reaches the shader (C79)
//!
//! The viewer turns FG's `<light>` XML elements into `fg_scene::Light`; this
//! module keeps the [`MAX_LIGHTS`] that matter for the current eye and packs
//! them into the uniform buffer (`GpuLight`). The shader evaluates the legacy
//! channels (ambient uniform, diffuse N·L, specular highlight), the windowed
//! inverse-square falloff (C175) and FG's spot cone (`spot-cutoff` /
//! `spot-exponent`).
//!
//! Contract: the score sorts by how much each light lights the focus (the eye
//! in model space): brightness × falloff × cone (zero outside `spot-cutoff`);
//! zero-intensity lights are dropped. `FG_LOG_LIGHTS=1` logs the selection.
//!
//! FG reference: `SGLight` (`simgear/scene/model/SGLight.cxx`),
//! `clustered.glsl` (spot cone, `get_square_falloff_attenuation`).

use glam::Vec3;

use crate::{GpuLight, MAX_LIGHTS, Renderer};

impl Renderer {
    /// Lights for the next frames (aircraft `<light>` elements, C79).
    ///
    /// Kept to [`MAX_LIGHTS`]: the shader loops over `light_count.x`, so the cost
    /// is bounded and the result deterministic. With a `focus` (the camera eye)
    /// the *near* lights win over the merely bright ones, which is what makes the
    /// cockpit's `canopy-ambient-*` lights win from inside (C80).
    pub fn set_lights(
        &mut self,
        lights: &[fg_scene::Light],
        focus: Option<Vec3>,
        model: glam::Mat4,
    ) {
        self.light_model = model;
        let mut sorted: Vec<&fg_scene::Light> =
            lights.iter().filter(|l| l.intensity > 0.001).collect();
        sorted.sort_by(|a, b| {
            // Punteggio = quanto quella luce illumina **il punto di riferimento**
            // (l'occhio): luminosità × attenuazione OSG alla distanza dal focus ×
            // dentro/fuori dal cono dello spot. È la stessa valutazione che fa
            // FG per le sue luci (C84): con la sola distanza vincevano gli spot
            // della consolle, che non toccano i pannelli, e la cabina restava nera.
            let score = |l: &fg_scene::Light| {
                let rgb =
                    |a: [f32; 3], d: [f32; 3], s: [f32; 3], k: usize| a[k] + d[k] + 0.5 * s[k];
                let brightness = l.intensity
                    * (rgb(l.ambient, l.diffuse, l.specular, 0)
                        + rgb(l.ambient, l.diffuse, l.specular, 1)
                        + rgb(l.ambient, l.diffuse, l.specular, 2))
                    / 3.0;
                let Some(focus) = focus else {
                    return brightness;
                };
                let delta = Vec3::from_array(l.position) - focus;
                let d = delta.length();
                // The same falloff the shader uses (C175): a light is worth a slot
                // when it *lights the subject*, not when it is bright in absolute.
                let range = l.range.max(0.5);
                let win = (1.0 - (d / range).powi(4)).clamp(0.0, 1.0);
                let [c, lin, q] = l.attenuation;
                let denom = (c + lin * d + q * d * d).max(1e-4);
                let att = (win * win) / denom;
                let cone = if l.spot {
                    let dir = Vec3::from_array(l.direction).normalize_or_zero();
                    let to_focus = (-delta).normalize_or_zero();
                    let cd = to_focus.dot(dir);
                    if cd < l.spot_cutoff_cos {
                        0.0
                    } else {
                        cd.max(0.0).powf(l.spot_exponent.max(0.0))
                    }
                } else {
                    1.0
                };
                brightness * att * cone
            };
            score(b)
                .partial_cmp(&score(a))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        self.frame_lights = [GpuLight::default(); MAX_LIGHTS];
        let n = sorted.len().min(MAX_LIGHTS);
        for (slot, light) in self.frame_lights.iter_mut().zip(sorted.iter().take(n)) {
            *slot = GpuLight {
                position: [
                    light.position[0],
                    light.position[1],
                    light.position[2],
                    light.range,
                ],
                color: [
                    light.diffuse[0],
                    light.diffuse[1],
                    light.diffuse[2],
                    light.intensity,
                ],
                ambient: [light.ambient[0], light.ambient[1], light.ambient[2], 0.0],
                specular: [light.specular[0], light.specular[1], light.specular[2], 0.0],
                direction: [
                    light.direction[0],
                    light.direction[1],
                    light.direction[2],
                    if light.spot { 1.0 } else { 0.0 },
                ],
                spot: [light.spot_cutoff_cos, light.spot_exponent, 0.0, 0.0],
                attenuation: [
                    light.attenuation[0],
                    light.attenuation[1],
                    light.attenuation[2],
                    0.0,
                ],
            };
        }
        self.light_count = [n as u32, 0, 0, 0];
        // Which lights made it into the frame: with `MAX_LIGHTS` at 8 out of a
        // G91's ~60, "the cabin is dark" and "the cabin light was not selected"
        // look the same on screen, so the selection is logged (`FG_LOG_LIGHTS=1`
        // keeps it out of a normal run).
        // Una riga sola che cambia quando cambia la luce: è il modo per sapere
        // se una manopola ha avuto effetto, senza guardare lo schermo.
        let total: f32 = sorted.iter().take(n).map(|l| l.intensity).sum();
        if (total - self.light_total).abs() > 1e-3 {
            self.light_total = total;
            log::info!("luci: {n} attive, intensità totale {total:.3}");
        }
        if std::env::var_os("FG_LOG_LIGHTS").is_some() {
            let names: Vec<String> = sorted
                .iter()
                .take(n)
                .map(|l| {
                    format!(
                        "{}@{:.2} pos=({:.1},{:.1},{:.1})",
                        if l.spot { "spot" } else { "point" },
                        l.intensity,
                        l.position[0],
                        l.position[1],
                        l.position[2]
                    )
                })
                .collect();
            log::info!(
                "luci: {} nel modello, {n} scelte: {}",
                lights.len(),
                names.join(", ")
            );
        }
    }
}

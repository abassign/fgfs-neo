//! # Mechanism: live livery switch (C216)
//!
//! FlightGear's G91 builds its liveries as a Canvas (`set_livery.nas`) from the
//! active livery records (`/sim/G91/liveries/active/*`): base image, optional
//! dirt and the symbol sprites. The renderer composes them natively at load
//! (`fg-assets/src/livery.rs`, C71) — this module re-composes and re-uploads
//! the textures of the meshes that carry a livery slot when the active records
//! change while the viewer is running (choosing a livery in the aircraft
//! dialog).
//!
//! Contract:
//! - input: the live property tree (`WindowScene::props`, mirrored from the
//!   aircraft's Nasal every frame), the aircraft root, the slots found at load
//!   (`livery_slot` in `fg-assets/src/livery.rs`) and the running `Renderer`;
//! - output: the texture bind group of every mesh of a changed slot is
//!   replaced with the newly composed PNG (DDS sources decoded by
//!   `livery_tree::load_image`); material colours (`active/diffuse`,
//!   `active/specular`, …) already reach the shader through the model's
//!   `<material>` animations;
//! - invariant: a slot whose layers did not change is not recomposed
//!   (fingerprint of the layer records); no slots → nothing happens;
//! - not supported: runtime change of the resolution (`resolution-set`) and
//!   of the symbol input fields is not recomposed unless the `symbol_0N`
//!   records in `/sim/G91/liveries/active/` change (the script updates them).

use std::path::PathBuf;

use fg_assets::livery::CanvasLayers;
use fg_render::Renderer;

use crate::livery_tree::canvas_layers;
use crate::window::WindowScene;

/// State carried across frames: the last composed fingerprint of each livery
/// slot.
pub struct LiveryLive {
    root: Option<PathBuf>,
    cache: PathBuf,
    slots: Vec<(usize, u8)>,
    keys: [u64; 2],
}

/// Fingerprint of what actually paints one livery layer.
fn layers_key(layers: &CanvasLayers) -> u64 {
    let mut key = format!(
        "{:?}|{:?}|{}|{:?}",
        layers.base, layers.dirty, layers.dirty_set, layers.symbols_dir
    );
    for symbol in &layers.symbols {
        key.push('|');
        key.push_str(symbol);
    }
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

impl LiveryLive {
    /// `slots` are the aircraft mesh indices and their livery slot (1 or 2);
    /// the initial keys are the records the load-time composition used, so no
    /// texture is re-uploaded until the livery actually changes.
    pub fn new(root: Option<PathBuf>, slots: Vec<(usize, u8)>, props: &fg_props::Tree) -> Self {
        let cache = crate::livery_tree::cache_dir();
        let keys = [
            layers_key(&canvas_layers(props, "001")),
            layers_key(&canvas_layers(props, "002")),
        ];
        Self {
            root,
            cache,
            slots,
            keys,
        }
    }

    /// Recompose the livery slots whose records changed and rebind the texture
    /// on the affected meshes. Called once per frame after the scripts ran.
    pub fn update(&mut self, scene: &mut Option<WindowScene>, renderer: Option<&Renderer>) {
        if self.slots.is_empty() {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let Some(scene) = scene.as_mut() else {
            return;
        };
        let Some(renderer) = renderer else {
            return;
        };
        for (index, suffix) in ["001", "002"].iter().enumerate() {
            let layers = canvas_layers(&scene.props, suffix);
            let key = layers_key(&layers);
            if key == self.keys[index] {
                continue;
            }
            if layers.is_empty() {
                self.keys[index] = key;
                continue;
            }
            let path = match fg_assets::livery::compose_layer_with(
                &root,
                &self.cache,
                &layers,
                &crate::livery_tree::load_image,
            ) {
                Ok(path) => path,
                Err(e) => {
                    log::warn!("livery: slot {suffix}: {e:#}");
                    continue;
                }
            };
            let slot = index as u8 + 1;
            let indices: Vec<usize> = self
                .slots
                .iter()
                .filter(|(_, s)| *s == slot)
                .map(|(i, _)| *i)
                .collect();
            let mut applied = 0usize;
            if let Some(gpu) = scene.aircraft.as_mut() {
                for mesh_index in &indices {
                    match renderer.set_mesh_texture_file(gpu, *mesh_index, &path, true) {
                        Ok(()) => applied += 1,
                        Err(e) => log::warn!("livery: mesh {mesh_index}: {e:#}"),
                    }
                }
            }
            if applied > 0 {
                self.keys[index] = key;
                log::info!(
                    "livery: slot {suffix} aggiornato ({applied} mesh) da {}",
                    layers.base.as_deref().unwrap_or("?")
                );
            }
        }
    }
}

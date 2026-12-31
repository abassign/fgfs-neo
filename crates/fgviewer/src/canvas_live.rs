//! # Mechanism: live Canvas surfaces (C215)
//!
//! FlightGear's instruments paint `<canvas>` surfaces from Nasal: the G91's
//! SFOM-83A collimator reticle is an image child whose translation follows the
//! view offset (`SFOM_83A_01.nas`). The Nasal host records the Canvas scene
//! graph (`CanvasRecord`) while the scripts run; this module turns that live
//! state into the texture of the meshes the canvas is placed on, and re-uploads
//! it only when the painted image changed (fingerprint).
//!
//! Contract:
//! - input: the live `CanvasRecord`s from `WindowScene::nasal`, the aircraft
//!   root directory and the running `Renderer` with the uploaded aircraft scene;
//! - output: `GpuScene::meshes[i].texture_bind_group` replaced for every mesh
//!   named by a canvas placement **only when its fingerprint changed**;
//! - invariant: no Canvas / no Nasal runtime → nothing happens (the static
//!   texture composed at load stays);
//! - not supported: text, paths, SVG and group scaling beyond the element's own
//!   `setSize`; those elements are ignored (recorded by `Canvas.*` no-op in the
//!   Nasal host and named by `canvas_summary()`).

use std::path::PathBuf;

use fg_assets::canvas::{self, CanvasPlacement};
use fg_render::Renderer;

use crate::window::WindowScene;

/// State carried across frames: the last painted fingerprint per canvas
/// object.
pub struct CanvasLive {
    root: Option<PathBuf>,
    hashes: Vec<(String, u64)>,
}

impl CanvasLive {
    /// `initial` are the placements whose texture was composed at load: their
    /// fingerprint is already on the GPU, so no recomposition happens until a
    /// script moves something.
    pub fn new(root: Option<PathBuf>, initial: &[CanvasPlacement]) -> Self {
        Self {
            root,
            hashes: initial
                .iter()
                .map(|p| (p.object.clone(), p.fingerprint()))
                .collect(),
        }
    }

    /// Recompose the Canvas surfaces whose live state changed and rebind their
    /// textures. Called once per frame after the aircraft's Nasal scripts ran.
    pub fn update(&mut self, scene: &mut Option<WindowScene>, renderer: Option<&Renderer>) {
        let Some(scene) = scene.as_mut() else {
            return;
        };
        let Some(nasal) = scene.nasal.as_mut() else {
            return;
        };
        let records = nasal.canvases();
        if records.is_empty() {
            return;
        }
        let placements = canvas::placements_from_canvases(&records);
        let Some(root) = self.root.clone() else {
            return;
        };
        let Some(renderer) = renderer else {
            return;
        };
        let Some(gpu) = scene.aircraft.as_mut() else {
            return;
        };
        for placement in &placements {
            // Only the surfaces composed at load are tracked: the livery
            // canvases place on the whole fuselage/wing and are painted
            // natively by `livery` (C71/C72), not from this renderer.
            if !self
                .hashes
                .iter()
                .any(|(name, _)| name == &placement.object)
            {
                continue;
            }
            let hash = placement.fingerprint();
            let changed = self
                .hashes
                .iter()
                .find(|(name, _)| name == &placement.object)
                .is_none_or(|(_, h)| *h != hash);
            if !changed {
                continue;
            }
            let image = canvas::render_image(&root, placement);
            let indices: Vec<usize> = gpu
                .meshes
                .iter()
                .enumerate()
                .filter(|(_, mesh)| mesh.name == placement.object)
                .map(|(i, _)| i)
                .collect();
            if indices.is_empty() {
                continue;
            }
            for index in &indices {
                renderer.set_mesh_texture(gpu, *index, &image, true);
            }
            match self
                .hashes
                .iter_mut()
                .find(|(name, _)| name == &placement.object)
            {
                Some(entry) => entry.1 = hash,
                None => self.hashes.push((placement.object.clone(), hash)),
            }
            log::debug!(
                "canvas: {} aggiornata ({} mesh, {} livelli)",
                placement.object,
                indices.len(),
                placement.layers.len()
            );
        }
    }
}

//! # Mechanism: live [OSM] layer options (C220)
//!
//! The launcher's **[OSM]** tab writes `/sim/rendering/osm/{roads,railways,
//! buildings,detailed}` (also passed as `--prop` at launch). Every frame this
//! watcher compares them with the world's current `OsmOptions`; when they
//! change it reloads the OSM tiles around the aircraft and replaces the OSM
//! GPU scene, without touching the terrain.
//!
//! Contract:
//! - no world / no renderer → nothing (the OSM scene stays as it is);
//! - the properties are read from `WindowScene::props` (the live tree, where
//!   the control socket `set` writes them);
//! - the six night-light sliders (`/sim/rendering/osm/night/*`, C231) do not
//!   change the geometry: the shader reads them every frame (`scene_light::
//!   night_light`), so they never trigger a reload;
//! - a failed upload keeps the previous scene and logs a warning.

use fg_assets::osm::OsmOptions;
use fg_render::Renderer;

use crate::window::WindowScene;

/// Synchronise the OSM layer with `/sim/rendering/osm/*`.
pub fn sync(scene: &mut Option<WindowScene>, renderer: Option<&Renderer>) {
    let Some(scene) = scene.as_mut() else {
        return;
    };
    let Some(world) = scene.world.as_mut() else {
        return;
    };
    let opts = OsmOptions::from_tree(&scene.props);
    let current = world.osm_options();
    if opts == current {
        return;
    }
    if opts.same_layers(&current) {
        // Only the night-light sliders moved: the shader applies them live,
        // the baked meshes stay as they are (no 6 s OSM reload).
        world.set_light_options(opts);
        return;
    }
    let Some(renderer) = renderer else {
        return;
    };
    let merged = world.set_osm(opts);
    match merged {
        Some(osm) => match renderer.upload(&osm) {
            Ok(gpu) => {
                log::info!(
                    "osm: {} mesh (strade={} ferrovie={} edifici={} alberi={} elettrodotti={} dettagli={} oggetti={} dettaglio={})",
                    osm.meshes.len(),
                    opts.roads,
                    opts.railways,
                    opts.buildings,
                    opts.trees,
                    opts.pylons,
                    opts.details,
                    opts.objects,
                    opts.detailed
                );
                scene.osm_scene = Some(gpu);
            }
            Err(e) => log::warn!("osm: upload fallito: {e:#}"),
        },
        None => {
            log::info!("osm: strato spento");
            scene.osm_scene = None;
        }
    }
}

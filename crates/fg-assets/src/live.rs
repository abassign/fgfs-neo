//! Live aircraft model (F2): geometry in **local** space + an animation plan.
//!
//! The F1 loader baked `<offsets>` (and, in F2, the XML animations) into the
//! vertices, so a moving part could never move again. Here the vertices stay
//! in the AC3D local frame and each mesh carries:
//!
//! - `base`: the XML `<offsets>` chain of the model that contains it (fixed);
//! - `ops`: the animation operations of that XML that name the object.
//!
//! At runtime [`LiveModel::evaluate`] turns the current property snapshot into
//! one local matrix per mesh (`base * A1 * A2 * ...`, in document order), which
//! the renderer uploads per frame. Hidden `select` objects get a zero-scale
//! matrix (degenerate triangles) instead of changing the draw list.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use fg_props::Tree;
use fg_scene::{Aabb, Blend, Mesh, MeshPose, Scene};
use glam::{Mat4, Vec3};

use crate::aircraft::{direct_text, read_offsets, resolve_path};
use crate::anim::{Animations, Cond, Op, eval, normalize_name, parse_condition};

/// Contesto della vista per le animazioni che dipendono dalla camera.
#[derive(Clone, Copy, Debug, Default)]
pub struct EvalCtx {
    /// Occhio della camera in **spazio modello** (per `dist-scale`).
    pub eye_local: Option<Vec3>,
}

/// Per-mesh animation plan (same order as `LiveModel::scene.meshes`).
#[derive(Clone, Debug)]
pub struct MeshAnim {
    /// XML `<offsets>` chain of the model that referenced this AC3D file.
    pub base: Mat4,
    /// Indices into `LiveModel::ops` that name this object.
    pub ops: Vec<u32>,
    /// Indices into `LiveModel::conditions`: the `<condition>` of every
    /// `<model>` node this geometry came through. All of them must hold.
    pub gates: Vec<u32>,
}

/// A `<pick>` and the mesh range it can react to.
///
/// FG attaches a pick callback to the node group created by the animation, so a
/// click only reaches objects **inside that group**: a container XML's pick
/// covers its whole subtree. Two switches in different files can share a name
/// (`sw_south` appears three times in the G91) and without the range a click on
/// one would fire the binding of another.
#[derive(Clone, Debug)]
pub struct PickScope {
    /// Meshes `first..end`, in `LiveModel::scene.meshes` order.
    pub first: usize,
    pub end: usize,
    pub pick: crate::anim::Pick,
}

/// A `<knob>`/`<slider>` and the mesh range it can react to (same rule as
/// [`PickScope`]: the callback lives on the node group of its animation).
#[derive(Clone, Debug)]
pub struct KnobScope {
    pub first: usize,
    pub end: usize,
    pub knob: crate::anim::Knob,
}

/// Aircraft model ready for live animation.
pub struct LiveModel {
    /// Meshes in AC3D local coordinates (never transformed at load).
    pub scene: Scene,
    pub parts: Vec<MeshAnim>,
    ops: Vec<Op>,
    /// Accumulated angle per `spin` operation (degrees), same index as `ops`.
    spin_deg: Vec<f32>,
    /// `<model><condition>` nodes, referenced by `parts[*].gates`.
    conditions: Vec<Cond>,
    /// `<texture>`/`<texture-prop>` overrides with the folder of the XML they
    /// came from (nested model files resolve relative to their own directory).
    textures: Vec<(PathBuf, crate::anim::TextureAnim)>,
    /// Luci procedurali dichiarate dai file di modello (`<light>`), con i gate
    /// `<model><condition>` sotto cui sono state trovate.
    lights: Vec<(Vec<u32>, crate::lights::Light)>,
    /// `<pick>` animations of every XML with the mesh range they cover (C102).
    picks: Vec<PickScope>,
    /// `<knob>`/`<slider>` animations, same treatment (C103).
    knobs: Vec<KnobScope>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AnimStats {
    pub transformed: usize,
    pub hidden: usize,
    /// Meshes whose material changes with the properties (emission/alpha).
    pub material: usize,
}

impl LiveModel {
    /// Apply the texture overrides declared in the model XML
    /// (`<animation><type>material</type>` with `<texture>`/`<texture-prop>`).
    ///
    /// This is FG's **livery** mechanism for model XMLs: the aircraft's
    /// `-set.xml`/livery XML writes the file name into a property (typically
    /// `sim/model/livery/texture`) and the animation replaces the texture of
    /// the listed objects. Names are resolved from the model's own folder, then
    /// from the aircraft root (PNG preferred over DDS, see `resolve_path`).
    ///
    /// Returns how many meshes were remapped.
    pub fn apply_textures(
        &mut self,
        props: &fg_props::Tree,
        model_dir: &std::path::Path,
        aircraft_root: &std::path::Path,
    ) -> usize {
        let mut remapped = 0;
        let mut missing: HashSet<String> = HashSet::new();
        for (dir, texture) in &self.textures {
            let Some(name) = texture.file(props) else {
                continue;
            };
            // FG's `findFileInPath`: the declaring XML's folder first, then the
            // model root, then the aircraft root.
            let path = resolve_texture(dir, aircraft_root, &name).or_else(|| {
                (dir != model_dir)
                    .then(|| resolve_texture(model_dir, aircraft_root, &name))
                    .flatten()
            });
            let Some(path) = path else {
                if missing.insert(name.clone()) {
                    log::warn!("texture di livrea non trovata: {name}");
                }
                continue;
            };
            for mesh in &mut self.scene.meshes {
                if texture.objects.contains(&mesh.name) && mesh.texture.as_deref() != Some(&path) {
                    mesh.texture = Some(path.clone());
                    remapped += 1;
                }
            }
        }
        remapped
    }

    pub fn is_empty(&self) -> bool {
        self.scene.meshes.is_empty()
    }

    /// Ogni proprietà che le condizioni del modello leggono (animazioni e
    /// `<model><condition>`): serve a scoprire gate che nascondono pezzi perché
    /// la proprietà non esiste nel nostro albero (C76).
    pub fn condition_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .ops
            .iter()
            .filter_map(|op| op.condition())
            .flat_map(|c| {
                let mut v = Vec::new();
                c.paths(&mut v);
                v
            })
            .collect();
        for cond in &self.conditions {
            cond.paths(&mut out);
        }
        out.sort();
        out.dedup();
        out
    }

    /// Luci procedurali attive per lo stato corrente, con intensità.
    pub fn lights(&self, props: &Tree) -> Vec<(&crate::lights::Light, f32)> {
        self.lights
            .iter()
            .filter(|(gates, _)| {
                gates
                    .iter()
                    .all(|&g| eval(&self.conditions[g as usize], props))
            })
            .map(|(_, light)| (light, light.intensity(props)))
            .collect()
    }

    pub fn light_count(&self) -> usize {
        self.lights.len()
    }

    /// I driver delle luci (`<dim-factor>` delle `<light>`): senza chiederli
    /// all'FDM il renderer non saprebbe mai che una luce si è accesa (C177).
    pub fn light_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .lights
            .iter()
            .flat_map(|(_, light)| light.property_paths())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Every property the animations read (drivers, not conditions), for the
    /// whole model: these are the values FG keeps in `/fdm/jsbsim/**`.
    pub fn animation_paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        for op in &self.ops {
            op.property_paths(&mut out);
        }
        out.sort();
        out.dedup();
        out
    }

    /// Properties the animations **read** (drivers, not conditions) for a range
    /// of meshes - the subtree of the XML a `<pick>` came from.
    ///
    /// After a cockpit click this is what has to be refreshed from the FDM:
    /// JSBSim turns the clicked input into the position the control is drawn at,
    /// and that is often a **different object** of the same panel
    /// (`sw_battery.xml` rotates `pin`, not the `sw_south` body that is clicked).
    pub fn animated_paths_in_range(&self, first: usize, end: usize) -> Vec<String> {
        let mut out = Vec::new();
        let end = end.min(self.parts.len());
        for part in self.parts.iter().take(end).skip(first) {
            for &op in &part.ops {
                if let Some(op) = self.ops.get(op as usize) {
                    op.property_paths(&mut out);
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    pub fn animation_count(&self) -> usize {
        self.ops.len()
    }

    /// Clickable objects of the whole model, with their actions and the meshes
    /// each `<pick>` covers (see [`PickScope`]).
    pub fn picks(&self) -> &[PickScope] {
        &self.picks
    }

    /// Draggable controls of the whole model, with the meshes each covers.
    pub fn knobs(&self) -> &[KnobScope] {
        &self.knobs
    }

    /// One local transform per mesh, for the current property snapshot.
    ///
    /// `dt_secs` is the time since the previous snapshot: `spin` animations
    /// are integrated (SimGear treats their value as RPM). `visible` gets one
    /// flag per mesh; hidden `select` objects also get a zero-scale matrix so a
    /// GPU path can keep the draw list stable.
    pub fn evaluate(
        &mut self,
        props: &Tree,
        dt_secs: f32,
        models: &mut Vec<MeshPose>,
        visible: &mut Vec<bool>,
    ) -> AnimStats {
        self.evaluate_with(props, dt_secs, &EvalCtx::default(), models, visible)
    }

    /// Come [`LiveModel::evaluate`], ma con il contesto della vista: serve a
    /// `dist-scale` (distanza dall'occhio, in spazio modello).
    pub fn evaluate_with(
        &mut self,
        props: &Tree,
        dt_secs: f32,
        ctx: &EvalCtx,
        models: &mut Vec<MeshPose>,
        visible: &mut Vec<bool>,
    ) -> AnimStats {
        models.clear();
        models.reserve(self.scene.meshes.len());
        visible.clear();
        visible.reserve(self.scene.meshes.len());

        // Integrate the spinning parts once per snapshot (not per mesh).
        let dt = dt_secs.clamp(0.0, 1.0);
        for (i, op) in self.ops.iter().enumerate() {
            if op.spin().is_some() {
                if let Some(rate) = op.spin_rate_deg_s(props) {
                    let angle = self.spin_deg[i] + rate * dt;
                    self.spin_deg[i] = angle.rem_euclid(360.0);
                }
            }
        }

        let mut stats = AnimStats::default();
        for (mesh_index, part) in self.parts.iter().enumerate() {
            let mesh = &self.scene.meshes[mesh_index];
            let mut varied = false;
            let mut pose = MeshPose {
                alpha: mesh.material.opacity,
                // Stable rank = load order (in FG it is the draw order inside
                // the same render bin): it breaks depth ties between coplanar
                // surfaces (C96). Capped so thousands of meshes do not add up
                // to a huge bias.
                layer: mesh_index.min(400) as f32,
                ..Default::default()
            };
            let mut anim = Mat4::IDENTITY;
            let mut shown = part
                .gates
                .iter()
                .all(|g| eval(&self.conditions[*g as usize], props));
            for &index in &part.ops {
                let op = &self.ops[index as usize];
                if op.hides(props) {
                    shown = false;
                    continue;
                }
                let matrix = if op.spin().is_some() {
                    op.spin_matrix(self.spin_deg[index as usize])
                } else if let Some(ds) = op.dist_scale() {
                    // senza occhio (render statico) non si scala nulla
                    ctx.eye_local.and_then(|eye| ds.matrix_for(eye, props))
                } else {
                    // `locked-track` è risolto al secondo passaggio, quando le
                    // posizioni di tutti gli oggetti sono note
                    op.matrix(props)
                };
                if let Some(matrix) = matrix {
                    // Document order: the first animation is applied first, so
                    // each matrix is prepended (base * A_n * ... * A_1).
                    anim = matrix * anim;
                    stats.transformed += 1;
                }
                if let crate::anim::Op::Tex(t) = op {
                    t.apply(props, &mut pose);
                }
                if let Some(mp) = op.material_pose(props) {
                    if let Some(a) = mp.alpha {
                        pose.alpha = a;
                    }
                    if let Some(e) = mp.emission {
                        pose.emission = e;
                    }
                    if let Some(d) = mp.diffuse {
                        pose.diffuse = d;
                        pose.diffuse_replace = true;
                    }
                    if let Some(a) = mp.ambient {
                        pose.ambient = a;
                        pose.ambient_replace = true;
                    }
                    if let Some(sp) = mp.specular {
                        pose.specular = sp;
                        pose.specular_replace = true;
                    }
                    varied = true;
                }
            }
            let model = part.base * anim;
            if !shown {
                stats.hidden += 1;
                pose.alpha = 0.0;
                pose.model = Mat4::from_scale(Vec3::ZERO) * model;
            } else {
                pose.model = model;
            }
            if varied {
                stats.material += 1;
            }
            visible.push(shown);
            models.push(pose);
        }
        self.resolve_locked_tracks(props, models, &mut stats);
        stats
    }

    /// Secondo passaggio: `locked-track` ruota l'oggetto per puntare al target.
    ///
    /// Serve perché la posizione del target dipende dalle sue animazioni, che
    /// il primo passaggio ha appena calcolato (in `SGTrackToAnimation` succede
    /// lo stesso, ma lì il grafo OSG visita i nodi in ordine).
    fn resolve_locked_tracks(&self, props: &Tree, models: &mut [MeshPose], stats: &mut AnimStats) {
        // indice nome → matrice dell'oggetto (spazio modello)
        let mut by_name: std::collections::HashMap<&str, Mat4> = std::collections::HashMap::new();
        for (i, mesh) in self.scene.meshes.iter().enumerate() {
            if models[i].model.is_finite() {
                by_name.entry(mesh.name.as_str()).or_insert(models[i].model);
            }
        }
        if by_name.is_empty() {
            return;
        }
        for (mesh_index, part) in self.parts.iter().enumerate() {
            for &index in &part.ops {
                let Some(lt) = self.ops[index as usize].locked_track() else {
                    continue;
                };
                let Some(target_model) = by_name.get(lt.target_name()).copied() else {
                    continue;
                };
                let point = lt.target_point(&target_model);
                if let Some(m) = lt.matrix_for(point, props) {
                    models[mesh_index].model = m * models[mesh_index].model;
                    stats.transformed += 1;
                }
            }
        }
    }

    /// Apply the animations once and drop hidden meshes (F1 behaviour).
    pub fn bake(&mut self, props: &Tree) -> Scene {
        let mut models = Vec::new();
        let mut visible = Vec::new();
        let stats = self.evaluate(props, 0.0, &mut models, &mut visible);
        let mut scene = Scene::new();
        for ((mesh, pose), shown) in self
            .scene
            .meshes
            .iter()
            .zip(models.iter())
            .zip(visible.iter())
        {
            if !shown {
                continue;
            }
            let mut mesh = mesh.clone();
            apply_transform(&mut mesh, &pose.model);
            mesh.material.opacity = pose.alpha;
            if pose.alpha < 0.999 {
                mesh.blend = Blend::Alpha;
            }
            mesh.material.diffuse = pose.diffuse_colour(mesh.material.diffuse);
            mesh.material.emissive = pose.emission;
            mesh.material.ambient = pose.ambient_colour(mesh.material.ambient);
            mesh.material.specular = pose.specular_colour(mesh.material.specular);
            scene.push(mesh);
        }
        log::debug!(
            "anim: {} ops, {} mesh trasformate, {} oggetti nascosti",
            self.ops.len(),
            stats.transformed,
            stats.hidden
        );
        scene.bounds = bounds(&scene);
        scene
    }
}

/// Load a FlightGear aircraft model tree as a live model.
pub fn load_live_model(
    path: &Path,
    aircraft_root: &Path,
    filter: &crate::ModelFilter,
) -> anyhow::Result<LiveModel> {
    let mut builder = Builder {
        scene: Scene::new(),
        parts: Vec::new(),
        ops: Vec::new(),
        picks: Vec::new(),
        knobs: Vec::new(),
        conditions: Vec::new(),
        textures: Vec::new(),
        lights: Vec::new(),
    };
    // Only the **current chain** is tracked (cycle detection). A `<model><path>`
    // is an *instance*: the G91 references `switch_panel_05_model.xml` from 21
    // different switch files, at 21 different places, and deduplicating by path
    // loaded just the first one - 20 switches simply did not exist (C110).
    let mut chain: Vec<PathBuf> = Vec::new();
    builder.load_xml(
        path,
        aircraft_root,
        Mat4::IDENTITY,
        &[],
        &mut chain,
        filter,
        &[],
    )?;
    if builder.scene.is_empty() {
        return Err(anyhow!("nessuna geometria caricata da {}", path.display()));
    }
    Ok(builder.finish())
}

struct Builder {
    scene: Scene,
    parts: Vec<MeshAnim>,
    ops: Vec<Op>,
    picks: Vec<PickScope>,
    knobs: Vec<KnobScope>,
    conditions: Vec<Cond>,
    textures: Vec<(PathBuf, crate::anim::TextureAnim)>,
    lights: Vec<(Vec<u32>, crate::lights::Light)>,
}

impl Builder {
    #[allow(clippy::too_many_arguments)]
    fn load_xml(
        &mut self,
        path: &Path,
        root: &Path,
        parent: Mat4,
        gates: &[u32],
        // Files currently being loaded (cycle detection, **not** deduplication).
        chain: &mut Vec<PathBuf>,
        filter: &crate::ModelFilter,
        // Animations inherited from the container XMLs above this file (C101).
        inherited: &[Op],
    ) -> anyhow::Result<()> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if chain.contains(&canonical) {
            log::warn!("ciclo di <model> ignorato: {}", path.display());
            return Ok(());
        }
        chain.push(canonical);

        let bytes =
            std::fs::read(path).with_context(|| format!("lettura XML: {}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        let doc = roxmltree::Document::parse(&text)
            .with_context(|| format!("parse XML: {}", path.display()))?;
        let root_node = doc.root_element();
        let transform = parent * read_offsets(root_node);
        let base = path.parent().unwrap_or_else(|| Path::new("."));

        // Meshes added while this file is loaded: its picks may reach them.
        let mesh_first = self.scene.meshes.len();
        let skip_objects = filter.skip_object_set();
        let motion_names: HashSet<String> = skip_objects.clone();
        let own = Animations::parse(root_node);
        // Picks are collected once per file (a container's `<pick>` used to be
        // dropped entirely, C101). The slot is reserved **now** so the list stays
        // in load order (containers before their children: the click handler
        // walks it backwards to get FG's "deepest node first"); the mesh range
        // is closed at the end of this function, once the subtree is loaded.
        let pick_slot = self.picks.len();
        let own_pick_count = own.picks().len();
        for pick in own.picks() {
            self.picks.push(PickScope {
                first: mesh_first,
                end: mesh_first,
                pick: pick.clone(),
            });
        }
        let knob_slot = self.knobs.len();
        let own_knob_count = own.knobs().len();
        for knob in own.knobs() {
            self.knobs.push(KnobScope {
                first: mesh_first,
                end: mesh_first,
                knob: knob.clone(),
            });
        }
        // Ops, on the other hand, apply to the geometry of the whole subtree:
        // the parent containers' animations travel down with the file's own.
        let animations = own.with_inherited(inherited);
        let effects = parse_effects(root_node);
        for texture in animations.texture_anims() {
            self.textures.push((base.to_path_buf(), texture));
        }
        // Luci procedurali del file (cabina, beacon, fari): in FG le raccoglie
        // SGLightBin in `/scenery/lights`; senza, gli interni restano neri (C78).
        if text.contains("<light>") || text.contains("<type>light</type>") {
            for mut light in crate::lights::parse_lights(&text) {
                // File/model space -> the hierarchy of `<offsets>` (G91 root z -0.45).
                light.transform(transform);
                self.lights.push((gates.to_vec(), light));
            }
        }

        if let Some(p) = direct_text(root_node, "path") {
            self.load_reference(
                base,
                root,
                &p,
                transform,
                gates,
                chain,
                filter,
                &motion_names,
                &animations,
                &effects,
            )?;
        }
        for model in root_node
            .children()
            .filter(|n| n.is_element() && n.has_tag_name("model"))
        {
            let Some(p) = direct_text(model, "path") else {
                continue;
            };
            let model_transform = transform * read_offsets(model);
            // `<model><condition>` gates the whole sub-tree: FG only loads and
            // shows this model while the predicate holds (stores, gauges,
            // lights, liveries). Ignoring it loaded every variant at once, so
            // coincident meshes fought for the same pixels.
            let mut model_gates = gates.to_vec();
            if let Some(cond) = parse_condition(model) {
                self.conditions.push(cond);
                model_gates.push((self.conditions.len() - 1) as u32);
            }
            self.load_reference(
                base,
                root,
                &p,
                model_transform,
                &model_gates,
                chain,
                filter,
                &motion_names,
                &animations,
                &effects,
            )?;
        }
        // FG's pick callback lives on this file's node group: it covers every
        // mesh of the subtree, and nothing outside it.
        let mesh_end = self.scene.meshes.len();
        for scope in &mut self.picks[pick_slot..pick_slot + own_pick_count] {
            scope.end = mesh_end;
        }
        for scope in &mut self.knobs[knob_slot..knob_slot + own_knob_count] {
            scope.end = mesh_end;
        }
        chain.pop();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn load_reference(
        &mut self,
        base: &Path,
        root: &Path,
        fg_path: &str,
        transform: Mat4,
        gates: &[u32],
        chain: &mut Vec<PathBuf>,
        filter: &crate::ModelFilter,
        motion_names: &HashSet<String>,
        animations: &Animations,
        effects: &std::collections::HashMap<String, EffectInfo>,
    ) -> anyhow::Result<()> {
        // `Effects/...` are effect/light rigs (compositor lights, sprites):
        // their geometry is a quad that FG draws with a shader. Without an
        // effects pipeline it would appear as a big opaque plate, so skip it.
        // The path may be relative (`Effects/lights/...`), not `/Effects/`.
        let is_effect = std::path::Path::new(&fg_path.replace('\\', "/"))
            .components()
            .any(|c| c.as_os_str().eq_ignore_ascii_case("Effects"));
        if filter.skip.iter().any(|s| fg_path.contains(s.as_str())) || is_effect {
            log::debug!(
                "modello saltato ({}): {fg_path}",
                if is_effect { "effetto" } else { "filtro" }
            );
            // Un rig di effetti è **geometria** finta (il quad di glow, che
            // saltiamo) ma può dichiarare `<light>`: quelle sono dato, e senza
            // di loro il faro di posizione, il beacon e il faro dei carrelli
            // non esistono proprio (le loro `.xml` stanno tutte sotto
            // `Effects/lights/`). Si leggono e si tengono.
            if is_effect
                && let Some(path) = resolve_path(base, root, fg_path)
                && let Ok(text) = std::fs::read_to_string(&path)
                && text.contains("<light>")
            {
                for light in crate::lights::parse_lights(&text) {
                    self.lights
                        .push((gates.to_vec(), light.transformed(transform)));
                }
            }
            return Ok(());
        }
        let Some(path) = resolve_path(base, root, fg_path) else {
            log::debug!("modello non trovato: {fg_path}");
            return Ok(());
        };

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match ext.as_str() {
            "xml" => self.load_xml(
                &path,
                root,
                transform,
                gates,
                chain,
                filter,
                animations.ops(),
            )?,
            "ac" => {
                // **Geometry** selection (`--only`): the *resolved* path is
                // matched, not the declared `<path>` (often just the file
                // name). Filtering XMLs does not work: `Radio/PTR175` lives
                // under `Canopy.xml`, so pruning the parent would never reach
                // it (C95). All XMLs are loaded (cheap).
                if !filter.keep_geometry(&path) {
                    log::debug!("geometry skipped (filter): {}", path.display());
                    return Ok(());
                }
                let mut part = crate::load_ac3d_skip(&path, motion_names)?;
                // Per-object selection (`--only-object`): keep only the meshes
                // whose name matches. This is how a single piece is isolated
                // inside an `.ac` without touching the aircraft data (C95).
                if !filter.only_object.is_empty() {
                    let before = part.meshes.len();
                    part.meshes.retain(|m| filter.keep_object(&m.name));
                    if part.meshes.len() != before {
                        log::debug!(
                            "{}: {} of {before} meshes kept (--only-object)",
                            path.display(),
                            part.meshes.len()
                        );
                    }
                    if part.meshes.is_empty() {
                        return Ok(());
                    }
                    part.bounds = fg_scene::Aabb::empty();
                    for m in &part.meshes {
                        part.bounds.union(&m.bounds());
                    }
                }
                // Guardia "unità sbagliate": se *tutto* il modello è enorme
                // (pollici al posto di metri) lo si scarta. Prima si scartava
                // il file intero appena **un** vertice usciva scala: il G91
                // perdeva la "vasca" della cabina (un vertice a z=83 m) e i
                // pannelli restavano senza il loro supporto (C85).
                const MAX_EXTENT_M: f32 = 25.0;
                let b = part.bounds;
                if b.is_empty() {
                    return Ok(());
                }
                let huge = b.min.abs().max_element() > MAX_EXTENT_M
                    || b.max.abs().max_element() > MAX_EXTENT_M;
                if huge {
                    // Un vertice fuori posto (nel G91: z = 83 m nella "vasca")
                    // non deve buttare via il pezzo **né** falsare il baricentro
                    // del modello (che ora serve alle viste chase): si tolgono
                    // solo i triangoli che sconfinano.
                    let limit = MAX_EXTENT_M;
                    let total = part.meshes.len();
                    let mut kept: Vec<_> = Vec::new();
                    for mut mesh in part.meshes.drain(..) {
                        let mb = mesh.bounds();
                        let sane = !mb.is_empty()
                            && mb.min.abs().max_element() <= limit
                            && mb.max.abs().max_element() <= limit;
                        if sane {
                            kept.push(mesh);
                            continue;
                        }
                        let mut tris = 0usize;
                        let mut indices = Vec::with_capacity(mesh.indices.len());
                        for tri in mesh.indices.chunks(3) {
                            let inside = tri.iter().all(|&i| {
                                let p = mesh.positions[i as usize];
                                p.iter().all(|v| v.abs() <= limit)
                            });
                            if inside {
                                indices.extend_from_slice(tri);
                                tris += 1;
                            }
                        }
                        if tris == 0 {
                            log::warn!(
                                "mesh fuori scala scartata: {} in {}",
                                mesh.name,
                                path.display()
                            );
                            continue;
                        }
                        let dropped = mesh.indices.len() / 3 - tris;
                        if dropped > 0 {
                            log::warn!(
                                "{}: {dropped} triangoli fuori scala tolti ({} tenuti) in {}",
                                mesh.name,
                                tris,
                                path.display()
                            );
                        }
                        mesh.indices = indices;
                        kept.push(mesh);
                    }
                    if kept.is_empty() {
                        log::warn!(
                            "modello fuori scala ignorato: {} bounds {:?}..{:?}",
                            path.display(),
                            b.min,
                            b.max
                        );
                        return Ok(());
                    }
                    log::warn!(
                        "modello {}: {} mesh fuori scala scartate, {} tenute (bounds {:?}..{:?})",
                        path.display(),
                        total - kept.len(),
                        kept.len(),
                        b.min,
                        b.max
                    );
                    part.meshes = kept;
                    part.bounds = fg_scene::Aabb::empty();
                    for m in &part.meshes {
                        part.bounds.union(&m.bounds());
                    }
                }
                log::debug!("modello {} bounds {:?}..{:?}", path.display(), b.min, b.max);
                // Gusci avvolti "al contrario": se la maggior parte delle normali
                // punta **verso** il centro dell'oggetto, dall'esterno si vedono
                // solo facce back e con `cull back` l'oggetto si attraversa (è il
                // "bianco attraverso il nero" delle coperture della consolle del
                // G91). In FG questi oggetti si vedono perché il culling è di
                // fatto spento: qui si disegnano double-sided (C95).
                let mut flipped = 0usize;
                for mesh in &mut part.meshes {
                    if mesh.blend == Blend::Opaque && inward_wound(mesh) {
                        mesh.double_sided = true;
                        flipped += 1;
                    }
                }
                if flipped > 0 {
                    log::info!(
                        "{}: {flipped} gusci avvolti al contrario → double-sided",
                        path.display()
                    );
                }

                let first = self.ops.len();
                self.ops.extend(animations.ops().iter().cloned());
                // Volumi di luce (glow finto di FG) scartati in questo file.
                let mut dropped_lights = 0usize;
                for mut mesh in part.meshes {
                    // Vetri e collimatori: in FG sono trasparenti (effetto
                    // `glass`/`transparent` o materiale con alpha). Se il nome
                    // dell'oggetto lo dice, si disegnano in alpha anche quando
                    // l'effetto del modello non lo dichiara (C89).
                    // Esperimento (C89): forzare double-sided sugli aerei per
                    // vedere quanto del "bianco attraverso il nero" sparisce.
                    if std::env::var_os("FG_AIRCRAFT_2SIDED").is_some() {
                        mesh.double_sided = true;
                    }
                    {
                        let n = mesh.name.to_ascii_lowercase();
                        let glassy = ["glass", "vetro", "combiner", "reflector", "vista"]
                            .iter()
                            .any(|k| n.contains(k));
                        if glassy && mesh.blend == Blend::Opaque {
                            mesh.blend = Blend::Alpha;
                        }
                    }
                    if let Some(info) = effects.get(&normalize_name(&mesh.name)) {
                        if info.light {
                            dropped_lights += 1;
                            log::debug!(
                                "volume di luce non disegnato (glow da bloom): {} in {}",
                                mesh.name,
                                path.display()
                            );
                            continue;
                        }
                        mesh.blend = info.blend;
                        if !info.cull {
                            mesh.double_sided = true;
                        }
                    }
                    if let Some(alpha) = crate::anim::static_alpha(animations, &mesh.name) {
                        mesh.material.opacity = alpha;
                        if alpha < 0.999 && mesh.blend == Blend::Opaque {
                            mesh.blend = Blend::Alpha;
                        }
                    }
                    let mut ops = Vec::new();
                    for (i, op) in animations.ops().iter().enumerate() {
                        if op.matches(&mesh.name) {
                            ops.push((first + i) as u32);
                            if op.is_noshadow() {
                                mesh.casts_shadow = false;
                            }
                        }
                    }
                    self.parts.push(MeshAnim {
                        base: transform,
                        ops,
                        gates: gates.to_vec(),
                    });
                    self.scene.meshes.push(mesh);
                }
                if dropped_lights > 0 {
                    log::info!(
                        "{} volumi di luce (glow finto di FG) non disegnati: {}",
                        dropped_lights,
                        path.display()
                    );
                }
            }
            _ => log::debug!("modello ignorato ({ext}): {}", path.display()),
        }
        Ok(())
    }

    fn finish(mut self) -> LiveModel {
        // Bounds of the modelled pose (base applied), used for cameras/logs.
        let mut bounds = Aabb::empty();
        for (mesh, part) in self.scene.meshes.iter().zip(self.parts.iter()) {
            expand_transformed(&mut bounds, mesh, &part.base);
        }
        self.scene.bounds = bounds;
        let spin_deg = vec![0.0; self.ops.len()];
        LiveModel {
            scene: self.scene,
            parts: self.parts,
            ops: self.ops,
            spin_deg,
            conditions: self.conditions,
            textures: self.textures,
            lights: self.lights,
            picks: self.picks,
            knobs: self.knobs,
        }
    }
}

/// Union of the mesh bounds transformed by `m` (8 corners).
fn expand_transformed(bounds: &mut Aabb, mesh: &Mesh, m: &Mat4) {
    let b = mesh.bounds();
    if b.is_empty() {
        return;
    }
    for i in 0..8 {
        let corner = Vec3::new(
            if i & 1 == 0 { b.min.x } else { b.max.x },
            if i & 2 == 0 { b.min.y } else { b.max.y },
            if i & 4 == 0 { b.min.z } else { b.max.z },
        );
        bounds.expand_point(m.transform_point3(corner));
    }
}

/// `<effect><inherits-from>` blocks: object name -> transparency class.
/// FG's effects are its rendering mechanism; here we only keep the semantic
/// bit we need (alpha, additive) so the transparent pass can be built.
/// Info di una mesh che arrivano dall'`<effect>` del modello.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EffectInfo {
    pub blend: Blend,
    /// The mesh is a **light volume**: FG's fake glow, a quad drawn by
    /// `Effects/procedural-light` (additive, no depth write, radial falloff).
    /// Our glow comes from `fg-render/src/bloom.rs`, so these quads must not be
    /// drawn at all — otherwise they are flat plates over the panel.
    ///
    /// The loader already skips the models that *live* under an `Effects/`
    /// directory, but that is a path test: identical quads sit next to their
    /// gauges (`Cockpit/Gauges/PHI/procedural_light_PHI_yellow.xml`,
    /// `Canopy/Gauges/SFOM_83A/procedural_light_gun_cross.xml`,
    /// `Parts/Accessories/StandIlluminatorALS.xml`) and used to be drawn as solid
    /// geometry. This flag makes the test follow the *effect*, wherever it is.
    pub light: bool,
    /// `false` quando l'effetto lascia il culling disattivato (o non lo risolve):
    /// in FG un `<use>cull-face</use>` senza `<parameter>` cade sul default del
    /// tipo (0 = off), e molti `.eff` degli aerei sono stub che non lo dichiarano
    /// (C88). Le coperture nere della consolle del G91 si vedono "al contrario"
    /// proprio per questo.
    pub cull: bool,
}

/// FG's glow quads inherit from an effect called `procedural-light*`
/// (`Effects/procedural-light.eff` and the per-light `.eff` that inherit it).
fn is_light_effect(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("procedural-light") || n.contains("procedural_light")
}

fn parse_effects(node: roxmltree::Node<'_, '_>) -> std::collections::HashMap<String, EffectInfo> {
    let mut map = std::collections::HashMap::new();
    for effect in node
        .descendants()
        .filter(|n| n.is_element() && n.has_tag_name("effect"))
    {
        let Some(inherits) = direct_text(effect, "inherits-from") else {
            continue;
        };
        // `<cull-face>` esplicito vince; `<use>` non risolto = off; assente =
        // come `model-default.eff` (cull back).
        let cull = match effect
            .children()
            .find(|n| n.is_element() && n.has_tag_name("cull-face"))
        {
            Some(node) => {
                let text = node.text().map(str::trim).unwrap_or_default();
                let uses = node
                    .children()
                    .any(|n| n.is_element() && n.has_tag_name("use"));
                if uses {
                    // `<use>cull-face</use>` senza `<parameter>`: in FG cade sul
                    // default del tipo (0 → off) **ma** non è verificato per gli
                    // stub degli aerei, quindi si resta prudenti (cull back) e si
                    // annota: la sonda fronte/retro dirà quale vale (C88).
                    true
                } else {
                    !text.eq_ignore_ascii_case("off")
                }
            }
            None => true,
        };
        let info = EffectInfo {
            blend: effect_blend(&inherits).unwrap_or(Blend::Opaque),
            light: is_light_effect(&inherits),
            cull,
        };
        for name in effect
            .children()
            .filter(|n| n.is_element() && n.has_tag_name("object-name"))
            .filter_map(|n| n.text())
        {
            map.insert(normalize_name(name.trim()), info);
        }
    }
    map
}

fn effect_blend(path: &str) -> Option<Blend> {
    let p = path.to_ascii_lowercase();
    if p.contains("glass") || p.contains("transparent") || p.contains("canopy") {
        Some(Blend::Alpha)
    } else if p.contains("flame") || p.contains("procedural-light") {
        Some(Blend::Additive)
    } else {
        None
    }
}

fn bounds(scene: &Scene) -> Aabb {
    let mut b = Aabb::empty();
    for m in &scene.meshes {
        b.union(&m.bounds());
    }
    b
}

fn apply_transform(mesh: &mut Mesh, m: &Mat4) {
    let nm = m.inverse().transpose();
    for p in &mut mesh.positions {
        *p = m.transform_point3(Vec3::from_array(*p)).to_array();
    }
    for n in &mut mesh.normals {
        let v = nm.transform_vector3(Vec3::from_array(*n));
        *n = if v.length_squared() > 1e-20 {
            v.normalize().to_array()
        } else {
            [0.0, 1.0, 0.0]
        };
    }
}

/// True quando la maggior parte delle normali del guscio punta **verso** il
/// proprio centro (avvolgimento invertito). Test puro di geometria: campiona i
/// triangoli, confronta la normale con la direzione centro-triangolo → centro
/// dell'oggetto; ignora i triangoli degeneri.
pub(crate) fn inward_wound(mesh: &fg_scene::Mesh) -> bool {
    if mesh.indices.len() < 12 || mesh.normals.is_empty() {
        return false;
    }
    let centre = mesh.bounds().center();
    let step = (mesh.indices.len() / 3 / 400).max(1); // al massimo ~400 triangoli
    let (mut outward, mut inward) = (0usize, 0usize);
    for tri in mesh.indices.chunks(3).step_by(step) {
        let [a, b, c] = [tri[0], tri[1], tri[2]];
        let (p0, p1, p2) = (
            mesh.positions[a as usize],
            mesh.positions[b as usize],
            mesh.positions[c as usize],
        );
        let centroid = Vec3::new(
            (p0[0] + p1[0] + p2[0]) / 3.0,
            (p0[1] + p1[1] + p2[1]) / 3.0,
            (p0[2] + p1[2] + p2[2]) / 3.0,
        );
        let away = centroid - centre;
        if away.length_squared() < 1e-12 {
            continue;
        }
        let normal = Vec3::from_array(mesh.normals[a as usize]);
        let d = normal.dot(away);
        if d > 1e-9 {
            outward += 1;
        } else if d < -1e-9 {
            inward += 1;
        }
    }
    inward > outward && inward >= 4
}

/// Resolve a livery texture name: the model's own folder first (FG resolves
/// `<texture>` from the XML's directory), then the aircraft root; the PNG
/// sibling wins over the `.dds`.
fn resolve_texture(
    model_dir: &std::path::Path,
    aircraft_root: &std::path::Path,
    name: &str,
) -> Option<std::path::PathBuf> {
    let path = resolve_path(model_dir, aircraft_root, name)?;
    crate::livery::with_png_fallback(path)
}

#[cfg(test)]
mod tests {
    use fg_scene::Mesh;

    fn quad(flip: bool) -> Mesh {
        // un "cubo" semplificato: 2 triangoli di una faccia + normale
        let mut mesh = Mesh {
            name: "probe".into(),
            positions: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
                [0.0, 0.0, -0.5],
            ],
            normals: vec![[0.0, 0.0, 1.0]; 5],
            uvs: vec![[0.0, 0.0]; 5],
            indices: if flip {
                vec![2, 1, 0, 3, 2, 0, 0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4]
            } else {
                vec![0, 1, 2, 0, 2, 3, 0, 4, 1, 1, 4, 2, 2, 4, 3, 3, 4, 0]
            },
            material: fg_scene::Material::default(),
            texture: None,
            blend: fg_scene::Blend::Opaque,
            casts_shadow: true,
            wrap: true,
            double_sided: false,
            night_color: Vec::new(),
        };
        if flip {
            for n in &mut mesh.normals {
                *n = [-n[0], -n[1], -n[2]];
            }
        }
        mesh
    }

    #[test]
    fn detects_shells_wound_the_wrong_way() {
        assert!(!super::inward_wound(&quad(false)), "guscio normale");
        assert!(super::inward_wound(&quad(true)), "guscio invertito");
    }

    use super::*;

    /// Minimal AC3D document with one named triangle.
    fn ac3d(name: &str) -> String {
        format!(
            "AC3Db\n\
             MATERIAL \"m\" rgb 1 1 1  amb 0.2 0.2 0.2  emis 0 0 0  spec 0.5 0.5 0.5  shi 64 trans 0\n\
             OBJECT world\n\
             kids 1\n\
             OBJECT poly\n\
             name \"{name}\"\n\
             numvert 3\n\
             0 0 0\n1 0 0\n0 1 0\n\
             numsurf 1\n\
             SURF 0x30\n\
             mat 0\n\
             refs 3\n\
             0 0 0\n1 0 0\n2 0 0\n\
             kids 0\n"
        )
    }

    fn fixture(xml: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fg-assets-live-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ac"), ac3d("plain")).unwrap();
        std::fs::write(dir.join("b.ac"), ac3d("gated")).unwrap();
        let path = dir.join("model.xml");
        std::fs::write(&path, xml).unwrap();
        path
    }

    #[test]
    fn model_condition_gates_subtree() {
        // `<model><condition>` must hide (not ignore) the sub-tree: FG loads
        // the stores/gauges/lights only while the predicate holds.
        let path = fixture(
            r#"<PropertyList>
                 <model><path>a.ac</path></model>
                 <model>
                   <path>b.ac</path>
                   <condition>
                     <equals>
                       <property>fdm/store/type</property>
                       <value>12</value>
                     </equals>
                   </condition>
                 </model>
               </PropertyList>"#,
        );
        let mut live = load_live_model(&path, path.parent().unwrap(), &Default::default()).unwrap();
        assert_eq!(live.scene.meshes.len(), 2);
        assert!(live.parts[1].gates.len() == 1);
        assert!(live.parts[0].gates.is_empty());

        let mut models = Vec::new();
        let mut visible = Vec::new();
        let stats = live.evaluate(&Tree::new(), 0.0, &mut models, &mut visible);
        assert_eq!(stats.hidden, 1);
        assert_eq!(visible, vec![true, false]);

        let mut props = Tree::new();
        props.set("/fdm/store/type", fg_props::PropValue::Float(12.0));
        let stats = live.evaluate(&props, 0.0, &mut models, &mut visible);
        assert_eq!(stats.hidden, 0);
        assert_eq!(visible, vec![true, true]);

        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    #[test]
    fn baked_scene_drops_gated_meshes() {
        // The F1 path (`bake`) must apply the same gates: hidden geometry is
        // dropped from the static scene, so it cannot shadow anything.
        let path = fixture(
            r#"<PropertyList>
                 <model><path>a.ac</path></model>
                 <model>
                   <path>b.ac</path>
                   <condition>
                     <greater-than>
                       <property>gear/position-norm</property>
                       <value>0.5</value>
                     </greater-than>
                   </condition>
                 </model>
               </PropertyList>"#,
        );
        let mut live = load_live_model(&path, path.parent().unwrap(), &Default::default()).unwrap();
        assert_eq!(live.bake(&Tree::new()).meshes.len(), 1);

        let mut props = Tree::new();
        props.set("/gear/position-norm", fg_props::PropValue::Float(0.8));
        assert_eq!(live.bake(&props).meshes.len(), 2);
        std::fs::remove_dir_all(path.parent().unwrap()).ok();
    }

    /// The lights' drivers must travel to the FDM (C177): without them the
    /// renderer never learns that a cabin light was switched on.
    #[test]
    fn a_light_publishes_its_drivers() {
        let lights = crate::lights::parse_lights(
            r#"<PropertyList><light>
                 <name>canopy-uv-sx</name><type>point</type>
                 <dim-factor>/fdm/jsbsim/systems/lightning/light-uv-instrument</dim-factor>
               </light></PropertyList>"#,
        );
        assert_eq!(lights.len(), 1);
        assert_eq!(
            lights[0].property_paths(),
            vec!["/fdm/jsbsim/systems/lightning/light-uv-instrument".to_string()]
        );
    }

    /// The bypass must follow the **effect**, not the directory (C171c): those
    /// quads are FG's fake glow, a 2 m plate that our bloom replaces. Drawn, they
    /// were the "solid white panel" over the cockpit instruments.
    #[test]
    fn light_volumes_are_recognised_by_their_effect_name() {
        for name in [
            "procedural-light-nav-left",
            "procedural_light_cockpit_gauge_spot_yellow",
            "procedural_light_gun_cross",
            "procedural_light_PHI_yellow",
            "procedural-light-nav-tail-yellow",
        ] {
            assert!(is_light_effect(name), "{name} is a light volume");
        }
        for name in [
            "Effects/model-transparent",
            "Aircraft/G91-R1B_HD/Models/Effects/exterior/interior-glass",
            "Effects/reflect",
            "flame_OrpheusMK803",
        ] {
            assert!(!is_light_effect(name), "{name} is not a light volume");
        }
    }
}

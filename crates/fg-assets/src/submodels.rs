//! `<submodels>`: oggetti generati dall'aereo (proiettili, paracadute, fumo).
//!
//! Porting semplificato di `flightgear/src/SubmodelSystem.cxx`:
//!
//! | FG | qui |
//! |---|---|
//! | `<trigger>` (fronte di salita) + `<delay>` + `<repeat>` | [`Submodels::update`] |
//! | `<offsets>` (posizione/orientamento di lancio) | `spawn_transform` |
//! | `<speed>` | velocità iniziale lungo l'asse di lancio |
//! | `<life>`, `<slaved>`, `<wind>`, `<buoyancy>`, `<aero>` | `life`, `slaved`; il resto è semplificato (gravità costante, niente vento/aero) |
//!
//! Le posizioni sono nello spazio della **scena** (quello in cui il renderer
//! disegna l'aereo): l'istanza viene generata con la matrice dell'aereo, così
//! «segue» l'aereo solo se `slaved`.

use std::collections::HashMap;
use std::path::Path;

use glam::{Mat4, Vec3};
use roxmltree::Node;

use crate::aircraft::{direct_text, read_offsets};
use crate::anim::{Cond, eval as eval_cond, parse_condition};
use fg_props::Tree;

/// Definizione di un `<submodel>`.
#[derive(Clone, Debug)]
pub struct SubmodelDef {
    pub name: String,
    /// Percorso del modello (`Aircraft/<nome>/…` o relativo).
    pub model: String,
    /// Proprietà di innesco (fronte di salita).
    pub trigger: Option<String>,
    /// Condizione facoltativa (`<condition>`).
    pub condition: Option<Cond>,
    /// Trasformazione di lancio, relativa all'aereo (offsets + yaw/pitch/roll).
    pub offsets: Mat4,
    pub speed: f32,
    pub delay: f32,
    pub life: f32,
    pub repeat: bool,
    pub slaved: bool,
    pub gravity: bool,
}

/// Istanza attiva di un submodel.
#[derive(Clone, Debug)]
pub struct Instance {
    pub def: usize,
    /// Posizione nello spazio scena.
    pub position: Vec3,
    pub velocity: Vec3,
    pub age: f32,
}

/// Insieme dei submodel di un aereo.
#[derive(Default)]
pub struct Submodels {
    pub defs: Vec<SubmodelDef>,
    pub instances: Vec<Instance>,
    /// ultimo stato del trigger (per il fronte di salita)
    last_trigger: HashMap<usize, bool>,
    /// tempo accumulato per i `<delay>`
    since_trigger: HashMap<usize, f32>,
    /// matrice dell'aereo all'ultimo update (per gli `slaved`)
    aircraft: Mat4,
}

impl Submodels {
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }

    /// Percorsi dei modelli da caricare (unici).
    pub fn model_paths(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .defs
            .iter()
            .map(|d| d.model.clone())
            .filter(|p| !p.is_empty())
            .collect();
        out.dedup();
        out
    }

    /// Carica tutti i `<submodels>` dichiarati in un file (set-file incluso).
    pub fn parse_from_file(path: &Path, root: &Path, search: &[std::path::PathBuf]) -> Self {
        let mut out = Submodels::default();
        let Ok(text) = std::fs::read_to_string(path) else {
            return out;
        };
        // gli `<submodels>` possono stare in un file incluso (`include=`)
        crate::nasal_host::walk_includes(&text, search, &mut |node| {
            if node.has_tag_name("submodels") {
                out.collect(node, root, search, 0);
            }
        });
        out
    }

    /// Carica i `<submodel>` da un nodo `<submodels>` (seguendo `<path>`).
    pub fn parse(node: Node<'_, '_>, root: &Path, search: &[std::path::PathBuf]) -> Self {
        let mut out = Submodels::default();
        out.collect(node, root, search, 0);
        out
    }

    fn collect(
        &mut self,
        node: Node<'_, '_>,
        root: &Path,
        search: &[std::path::PathBuf],
        depth: usize,
    ) {
        if depth > 8 {
            return;
        }
        // `<submodels><path>Aircraft/.../Submodels.xml</path>`
        if let Some(p) = direct_text(node, "path") {
            if let Some(file) = resolve(root, search, &p) {
                if let Ok(text) = std::fs::read_to_string(&file) {
                    if let Ok(doc) = roxmltree::Document::parse(&text) {
                        self.collect(doc.root_element(), root, search, depth + 1);
                    }
                }
            }
        }
        for sm in node
            .children()
            .filter(|n| n.is_element() && n.has_tag_name("submodel"))
        {
            if let Some(def) = parse_submodel(sm) {
                self.defs.push(def);
            }
        }
        // `<submodels>` può contenere altri `<submodels>` annidati
        for child in node
            .children()
            .filter(|n| n.is_element() && n.has_tag_name("submodels"))
        {
            self.collect(child, root, search, depth + 1);
        }
    }

    /// Avanza di `dt` secondi: innesca i submodel e integra le istanze.
    ///
    /// `aircraft` è la matrice dell'aereo in spazio scena; `velocity` la sua
    /// velocità (usata per la velocità iniziale, se nota).
    pub fn update(&mut self, props: &Tree, dt: f32, aircraft: Mat4, velocity: Vec3) -> usize {
        self.aircraft = aircraft;
        let dt = dt.clamp(0.0, 0.5);
        let mut spawned = 0;

        // il trigger e la condizione si leggono prima (self serve mutabile dopo)
        let plan: Vec<(usize, Option<String>, f32, bool)> = self
            .defs
            .iter()
            .enumerate()
            .map(|(i, def)| {
                let ok = def
                    .condition
                    .as_ref()
                    .map(|c| eval_cond(c, props))
                    .unwrap_or(true);
                (
                    i,
                    if ok { def.trigger.clone() } else { None },
                    def.delay,
                    def.repeat,
                )
            })
            .collect();
        for (i, trigger, delay, repeat) in plan {
            let Some(trigger) = trigger else {
                continue;
            };
            let now = props.get(&trigger).map(|v| v.as_bool()).unwrap_or(false);
            let was = self.last_trigger.get(&i).copied().unwrap_or(false);
            self.last_trigger.insert(i, now);

            if !now {
                // trigger rilasciato: si riarma
                self.since_trigger.remove(&i);
                continue;
            }
            if !was {
                // fronte di salita: primo sparo dopo `<delay>`
                self.since_trigger.insert(i, delay);
            }
            // countdown e sparo (con `<repeat>` si ripete ogni `<delay>`)
            let mut fire = false;
            if let Some(t) = self.since_trigger.get_mut(&i) {
                *t -= dt;
                if *t <= 0.0 {
                    fire = true;
                    if repeat {
                        *t = delay.max(1.0 / 60.0);
                    } else {
                        *t = f32::INFINITY;
                    }
                }
            }
            if fire && (repeat || !self.instances.iter().any(|x| x.def == i)) {
                self.spawn(i, velocity);
                spawned += 1;
            }
        }

        // integrazione
        for inst in &mut self.instances {
            let def = &self.defs[inst.def];
            inst.age += dt;
            if def.slaved {
                // resta attaccato all'aereo (mantiene l'offset di lancio)
                inst.position = (self.aircraft * def.offsets)
                    .to_scale_rotation_translation()
                    .2;
                continue;
            }
            if def.gravity {
                inst.velocity.y -= 9.81 * dt;
            }
            inst.position += inst.velocity * dt;
        }
        self.instances
            .retain(|inst| self.defs[inst.def].life <= 0.0 || inst.age < self.defs[inst.def].life);
        spawned
    }

    fn spawn(&mut self, def: usize, aircraft_velocity: Vec3) {
        let d = &self.defs[def];
        let m = self.aircraft * d.offsets;
        let forward = m.transform_vector3(Vec3::X).normalize_or_zero();
        let position = m.transform_point3(Vec3::ZERO);
        let velocity = if d.slaved {
            Vec3::ZERO
        } else {
            forward * d.speed + aircraft_velocity
        };
        self.instances.push(Instance {
            def,
            position,
            velocity,
            age: 0.0,
        });
    }

    /// Matrici da disegnare: `(percorso del modello, trasformazione in scena)`.
    pub fn draw_list(&self) -> Vec<(&str, Mat4)> {
        self.instances
            .iter()
            .map(|inst| {
                let def = &self.defs[inst.def];
                let rot = (self.aircraft * def.offsets).to_scale_rotation_translation();
                (
                    def.model.as_str(),
                    Mat4::from_scale_rotation_translation(rot.0, rot.1, inst.position),
                )
            })
            .collect()
    }
}

fn resolve(root: &Path, search: &[std::path::PathBuf], path: &str) -> Option<std::path::PathBuf> {
    let p = Path::new(path);
    if p.is_absolute() && p.is_file() {
        return Some(p.to_path_buf());
    }
    let rel = path
        .strip_prefix("Aircraft/")
        .and_then(|r| r.split_once('/'));
    for base in search.iter().chain(std::iter::once(&root.to_path_buf())) {
        if let Some((_, tail)) = rel {
            let c = base.join(tail);
            if c.is_file() {
                return Some(c);
            }
        }
        let c = base.join(path);
        if c.is_file() {
            return Some(c);
        }
    }
    None
}

fn parse_submodel(sm: Node<'_, '_>) -> Option<SubmodelDef> {
    let model = direct_text(sm, "model")?;
    // offsets + rotazioni di lancio (pitch/yaw/roll-offset come FG)
    let mut offsets = read_offsets(sm);
    let deg = |tag: &str| -> f32 {
        sm.children()
            .find(|n| n.is_element() && n.has_tag_name(tag))
            .and_then(|n| n.text())
            .and_then(|t| t.trim().parse::<f32>().ok())
            .unwrap_or(0.0)
    };
    let rot = Mat4::from_euler(
        glam::EulerRot::ZYX,
        deg("yaw-offset").to_radians(),
        deg("pitch-offset").to_radians(),
        deg("roll-offset").to_radians(),
    );
    offsets *= rot;
    let num = |tag: &str, default: f32| -> f32 {
        sm.children()
            .find(|n| n.is_element() && n.has_tag_name(tag))
            .and_then(|n| n.text())
            .and_then(|t| t.trim().parse::<f32>().ok())
            .unwrap_or(default)
    };
    let bool_of = |tag: &str, default: bool| -> bool {
        sm.children()
            .find(|n| n.is_element() && n.has_tag_name(tag))
            .and_then(|n| n.text())
            .map(|t| {
                let t = t.trim();
                t.eq_ignore_ascii_case("true") || t == "1"
            })
            .unwrap_or(default)
    };
    Some(SubmodelDef {
        name: direct_text(sm, "name").unwrap_or_default(),
        model,
        trigger: direct_text(sm, "trigger"),
        condition: parse_condition(sm),
        offsets,
        // FG: `<speed>` in m/s (knots se `speed-knots`); qui solo m/s
        speed: num("speed", 0.0),
        delay: num("delay", 0.0),
        life: num("life", 0.0),
        repeat: bool_of("repeat", false),
        slaved: bool_of("slaved", false),
        gravity: !bool_of("slaved", false) && !bool_of("no-gravity", false),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fg_props::PropValue;

    fn parse(xml: &str) -> Submodels {
        let doc = roxmltree::Document::parse(xml).unwrap();
        Submodels::parse(doc.root_element(), Path::new("."), &[])
    }

    #[test]
    fn parses_trigger_speed_and_offsets() {
        let sm = parse(
            r#"<PropertyList><submodels>
                 <submodel>
                   <name>bullet</name>
                   <model>Aircraft/x/bullet.xml</model>
                   <trigger>ai/submodels/trigger</trigger>
                   <speed>800</speed>
                   <life>5</life>
                   <repeat>true</repeat>
                   <offsets><x-m>-3</x-m></offsets>
                 </submodel>
               </submodels></PropertyList>"#,
        );
        assert_eq!(sm.defs.len(), 1);
        let d = &sm.defs[0];
        assert_eq!(d.name, "bullet");
        assert_eq!(d.trigger.as_deref(), Some("ai/submodels/trigger"));
        assert_eq!(d.speed, 800.0);
        assert!(d.repeat);
        assert_eq!(sm.model_paths(), vec!["Aircraft/x/bullet.xml".to_string()]);
    }

    #[test]
    fn trigger_spawns_once_per_rising_edge() {
        let mut sm = parse(
            r#"<PropertyList><submodels>
                 <submodel>
                   <model>bullet.xml</model>
                   <trigger>trigger</trigger>
                   <speed>100</speed>
                   <offsets><x-m>1</x-m></offsets>
                 </submodel>
               </submodels></PropertyList>"#,
        );
        let mut props = Tree::new();
        let ac = Mat4::IDENTITY;
        // trigger assente: niente
        assert_eq!(sm.update(&props, 0.1, ac, Vec3::ZERO), 0);
        // fronte di salita: uno spawn, con velocità lungo +X
        props.set("/trigger", PropValue::Bool(true));
        assert_eq!(sm.update(&props, 0.1, ac, Vec3::ZERO), 1);
        assert_eq!(sm.instances.len(), 1);
        assert!((sm.instances[0].velocity.x - 100.0).abs() < 1e-3);
        // ancora alto: nessun nuovo spawn
        assert_eq!(sm.update(&props, 0.1, ac, Vec3::ZERO), 0);
    }

    #[test]
    fn instances_fly_and_expire() {
        let mut sm = parse(
            r#"<PropertyList><submodels>
                 <submodel>
                   <model>b.xml</model>
                   <trigger>t</trigger>
                   <speed>10</speed>
                   <life>0.5</life>
                   <no-gravity>true</no-gravity>
                 </submodel>
               </submodels></PropertyList>"#,
        );
        let mut props = Tree::new();
        props.set("/t", PropValue::Bool(true));
        sm.update(&props, 0.1, Mat4::IDENTITY, Vec3::ZERO);
        let x0 = sm.instances[0].position.x;
        sm.update(&props, 0.1, Mat4::IDENTITY, Vec3::ZERO);
        assert!(sm.instances[0].position.x > x0);
        // dopo la vita l'istanza sparisce
        for _ in 0..6 {
            sm.update(&props, 0.1, Mat4::IDENTITY, Vec3::ZERO);
        }
        assert!(sm.instances.is_empty());
    }

    #[test]
    fn slaved_instances_follow_the_aircraft() {
        let mut sm = parse(
            r#"<PropertyList><submodels>
                 <submodel>
                   <model>c.xml</model>
                   <trigger>t</trigger>
                   <slaved>true</slaved>
                 </submodel>
               </submodels></PropertyList>"#,
        );
        let mut props = Tree::new();
        props.set("/t", PropValue::Bool(true));
        sm.update(
            &props,
            0.1,
            Mat4::from_translation(Vec3::new(5.0, 0.0, 0.0)),
            Vec3::ZERO,
        );
        // l'aereo si sposta: l'istanza slaved lo segue
        sm.update(
            &props,
            0.1,
            Mat4::from_translation(Vec3::new(9.0, 0.0, 0.0)),
            Vec3::ZERO,
        );
        assert!((sm.instances[0].position.x - 9.0).abs() < 1e-3);
    }
}

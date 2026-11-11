//! Luci procedurali degli aerei (`<light>` negli XML di modello).
//!
//! In FG una luce non è codice: è un elemento `<light>` in un XML caricato dal
//! modello (`Models/Parts/Composer/*.xml` per il G91), raccolto da `SGLightBin`
//! in `/scenery/lights/light[n]`. Servono a illuminare la **cabina**
//! (`canopy-ambient-*`), i fari, i beacon. Senza di loro gli interni restano
//! neri anche se la geometria c'è (C78).
//!
//! Riferimento: `simgear/scene/model/SGLightBin.cxx`,
//! `simgear/scene/util/parse_color.cxx` (colori `r/g/b/a` 0..1).

use fg_props::Tree;
use roxmltree::Node;

/// `<type>` di una luce. `point`/`spot` coprono gli aerei; il resto è tenuto
/// per non perdere informazione.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    Point,
    Spot,
    Directional,
    Other,
}

#[derive(Clone, Debug)]
pub struct Light {
    pub name: String,
    pub kind: LightKind,
    /// Posizione nello spazio del modello (FG: X indietro, Y destra, Z su), metri.
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub ambient: [f32; 4],
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    /// `attenuation`: costante, lineare, quadratica.
    pub attenuation: [f32; 3],
    pub spot_exponent: f32,
    /// Proprietà che modulano l'intensità (`<dim-factor>`, `<intensity>`).
    pub factors: Vec<String>,
}

impl Light {
    /// Intensità corrente (0 = spenta): prodotto dei `<dim-factor>` e
    /// `<intensity>`, come fa l'espressione di `SGLightBin`.
    pub fn intensity(&self, props: &Tree) -> f32 {
        self.factors
            .iter()
            .map(|p| props.get_number(p, 1.0) as f32)
            .product::<f32>()
            .clamp(0.0, 4.0)
    }
}

/// Legge gli `<light>` di un file di modello. `None`/vuoto se non ce ne sono.
pub fn parse_lights(xml: &str) -> Vec<Light> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    doc.root_element()
        .descendants()
        .filter(|n| n.is_element() && n.has_tag_name("light"))
        .filter_map(|n| light(n))
        .collect()
}

fn light(node: Node<'_, '_>) -> Option<Light> {
    let kind = match direct_text(node, "type").as_deref() {
        Some("point") => LightKind::Point,
        Some("spot") => LightKind::Spot,
        Some("directional") => LightKind::Directional,
        _ => LightKind::Other,
    };
    let pos = node
        .children()
        .find(|n| n.is_element() && n.has_tag_name("position"));
    let dir = node
        .children()
        .find(|n| n.is_element() && n.has_tag_name("direction"));
    let attenuation = node
        .children()
        .find(|n| n.is_element() && n.has_tag_name("attenuation"));
    let color = |tag: &str| -> [f32; 4] {
        let Some(c) = node
            .children()
            .find(|n| n.is_element() && n.has_tag_name(tag))
        else {
            return [0.0, 0.0, 0.0, 1.0];
        };
        [
            direct_number(c, "r") as f32,
            direct_number(c, "g") as f32,
            direct_number(c, "b") as f32,
            direct_number(c, "a").max(1.0) as f32,
        ]
    };
    // `<dim-factor>` può essere un valore o un'espressione: si raccolgono le
    // proprietà citate, che sono quelle da valutare a ogni frame.
    let mut factors = Vec::new();
    for dim in node
        .children()
        .filter(|n| n.is_element() && n.has_tag_name("dim-factor"))
    {
        collect_props(dim, &mut factors);
        if let Some(text) = dim.text().map(str::trim).filter(|t| !t.is_empty()) {
            if let Ok(v) = text.parse::<f64>() {
                if v <= 0.0 {
                    // `<dim-factor>0</dim-factor>`: luce spenta a priori
                    factors.push("/sim/lights-disabled-by-data".to_string());
                }
            }
        }
    }
    Some(Light {
        name: direct_text(node, "name").unwrap_or_default(),
        kind,
        position: [triplet(pos, "x"), triplet(pos, "y"), triplet(pos, "z")],
        direction: [triplet(dir, "x"), triplet(dir, "y"), triplet(dir, "z")],
        ambient: color("ambient"),
        diffuse: color("diffuse"),
        specular: color("specular"),
        attenuation: [
            triplet(attenuation, "c"),
            triplet(attenuation, "l"),
            triplet(attenuation, "q"),
        ],
        spot_exponent: direct_number(node, "spot-exponent") as f32,
        factors,
    })
}

fn collect_props(node: Node<'_, '_>, out: &mut Vec<String>) {
    for n in node.descendants().filter(Node::is_element) {
        if n.has_tag_name("property") {
            if let Some(t) = n.text().map(str::trim).filter(|t| !t.is_empty()) {
                out.push(if t.starts_with('/') {
                    t.to_string()
                } else {
                    format!("/{t}")
                });
            }
        }
    }
}

/// `<x-m>` quando c'è (metri), altrimenti `<x>`; niente `max`, i valori
/// negativi sono normali (X indietro nello spazio del modello).
fn triplet(node: Option<Node<'_, '_>>, axis: &str) -> f32 {
    let Some(node) = node else {
        return 0.0;
    };
    match direct_text(node, &format!("{axis}-m")) {
        Some(text) => text.parse().unwrap_or(0.0),
        None => direct_number(node, axis) as f32,
    }
}

fn direct_number(node: Node<'_, '_>, tag: &str) -> f64 {
    direct_text(node, tag)
        .and_then(|t| t.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn direct_text(node: Node<'_, '_>, tag: &str) -> Option<String> {
    node.children()
        .find(|n| n.is_element() && n.has_tag_name(tag))
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToOwned::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Forma di `Models/Parts/Composer/canopy-ambient-gray-specular.xml`.
    const LIGHT_XML: &str = r#"<PropertyList>
        <light>
            <name>canopy-uv-sx</name>
            <type>point</type>
            <position><x-m>-2.0</x-m><y-m>0.0</y-m><z-m>0.9</z-m></position>
            <direction><x>-1.0</x><y>0.0</y><z>0.0</z></direction>
            <ambient><r>0.0</r><g>0.0</g><b>0.0</b><a>1</a></ambient>
            <diffuse><r>0.9</r><g>0.9</g><b>0.9</b><a>1</a></diffuse>
            <specular><r>1.0</r><g>1.0</g><b>1.0</b><a>1</a></specular>
            <attenuation><c>1.0</c><l>0.09</l><q>0.032</q></attenuation>
            <spot-exponent>5</spot-exponent>
            <dim-factor>
                <expression><product>
                    <property>sim/G91/configuration/compositor/canopy-ambient-gray-specular-dimmer</property>
                    <value>1.0</value>
                </product></expression>
            </dim-factor>
        </light>
    </PropertyList>"#;

    #[test]
    fn parses_a_canopy_light_like_the_g91s() {
        let lights = parse_lights(LIGHT_XML);
        assert_eq!(lights.len(), 1);
        let l = &lights[0];
        assert_eq!(l.name, "canopy-uv-sx");
        assert_eq!(l.kind, LightKind::Point);
        assert_eq!(l.position, [-2.0, 0.0, 0.9]);
        assert!((l.diffuse[0] - 0.9).abs() < 1e-6);
        assert_eq!(l.attenuation, [1.0, 0.09, 0.032]);
        // l'intensità segue la proprietà dell'aereo
        let mut tree = Tree::new();
        tree.set(
            "/sim/G91/configuration/compositor/canopy-ambient-gray-specular-dimmer",
            fg_props::PropValue::Float(0.15),
        );
        assert!((l.intensity(&tree) - 0.15).abs() < 1e-6);
        // proprietà assente → 1 (come un'espressione senza termini)
        assert!((l.intensity(&Tree::new()) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn doc_without_lights_gives_nothing() {
        assert!(parse_lights("<PropertyList><model/></PropertyList>").is_empty());
        assert!(parse_lights("not xml").is_empty());
    }
}

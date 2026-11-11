//! Ponte fra i formati delle proprietà.
//!
//! Tre rappresentazioni convivono per scelta:
//!
//! | tipo | dove | perché |
//! |---|---|---|
//! | `fg_scene::props::PropMap` | `fg-sim` (snapshot JSON di FG) | è il formato "di filo" del httpd |
//! | `fg_props::Tree` | Nasal, animazioni, `<condition>` | è lo stato vero, con tipi e percorsi |
//! | `Value` (Nasal) | script | |
//!
//! Le animazioni leggono **solo** l'albero; qui ci sono le conversioni, così il
//! resto del codice non deve sapere che `fg-sim` parla un'altra lingua.

use fg_props::{PropValue, Tree};
use fg_scene::props::{PropMap, PropValue as MapValue};

/// `PropValue` (albero) → valore dello snapshot.
pub fn to_map_value(v: &PropValue) -> MapValue {
    match v {
        PropValue::Bool(b) => MapValue::Bool(*b),
        PropValue::Int(i) => MapValue::Number(*i as f64),
        PropValue::Float(f) => MapValue::Number(*f),
        PropValue::String(s) => MapValue::Text(s.to_string()),
    }
}

/// Valore dello snapshot → `PropValue` (albero).
pub fn to_tree_value(v: &MapValue) -> PropValue {
    match v {
        MapValue::Bool(b) => PropValue::Bool(*b),
        MapValue::Number(n) => PropValue::Float(*n),
        MapValue::Text(s) => PropValue::String(std::rc::Rc::from(s.as_str())),
    }
}

/// Costruisce un albero dai valori piatti di uno snapshot di FG.
pub fn tree_from_map(map: &PropMap) -> Tree {
    let mut tree = Tree::new();
    overlay(&mut tree, map);
    tree
}

/// Copia i valori dello snapshot nell'albero (sovrascrive quelli esistenti).
pub fn overlay(tree: &mut Tree, map: &PropMap) {
    for (path, v) in map {
        tree.set(path, to_tree_value(v));
    }
}

/// Come [`overlay`], ma **senza toccare** i percorsi che iniziano con uno dei
/// prefissi dati.
///
/// L'albero Nasal è una copia: sovrapporla a quella del renderer va bene per le
/// proprietà che gli script scrivono, ma non per quelle che possiede un'altra
/// sorgente (l'FDM): la copia di Nasal è vecchia e congelerebbe la cabina.
/// Come [`overlay`], ma **solo** per i percorsi accettati dal filtro.
///
/// Serve per le parti di un namespace che possiede un'altra sorgente: in
/// `/fdm/jsbsim/**` i valori li calcola l'FDM, tranne i sottoalberi `…/gui/…`
/// che gli script dell'aereo scrivono per la strumentazione e i pannelli
/// (l'avanzamento dell'avviamento motore, per esempio: senza, la sequenza di
/// messaggi non arriva mai a chi la mostra).
pub fn overlay_matching(tree: &mut Tree, map: &PropMap, keep: impl Fn(&str) -> bool) {
    for (path, v) in map {
        if keep(path) {
            tree.set(path, to_tree_value(v));
        }
    }
}

pub fn overlay_except(tree: &mut Tree, map: &PropMap, except: &[&str]) {
    for (path, v) in map {
        if except.iter().any(|prefix| path.starts_with(prefix)) {
            continue;
        }
        tree.set(path, to_tree_value(v));
    }
}

/// Mappa piatta dell'albero (per confronti, log, `--dump-props`).
pub fn map_from_tree(tree: &Tree) -> PropMap {
    tree.flatten()
        .iter()
        .map(|(k, v)| (k.clone(), to_map_value(v)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_map_tree() {
        let mut map = PropMap::new();
        map.insert("/a/b".into(), MapValue::Number(1.5));
        map.insert("/a/flag".into(), MapValue::Bool(true));
        map.insert("/a/name".into(), MapValue::Text("g91".into()));
        let tree = tree_from_map(&map);
        assert_eq!(tree.get_number("/a/b", 0.0), 1.5);
        assert!(tree.get_bool("/a/flag", false));
        assert_eq!(tree.get_text("/a/name").as_deref(), Some("g91"));
        let back = map_from_tree(&tree);
        assert_eq!(back.get("/a/b"), map.get("/a/b"));
    }

    #[test]
    fn overlay_wins_over_existing_values() {
        let mut tree = Tree::new();
        tree.set("/sim/a", PropValue::Float(1.0));
        let mut map = PropMap::new();
        map.insert("/sim/a".into(), MapValue::Number(9.0));
        overlay(&mut tree, &map);
        assert_eq!(tree.get_number("/sim/a", 0.0), 9.0);
    }
}

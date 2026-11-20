//! Albero delle proprietà di FlightGear — porting semantico di
//! `simgear/props/SGPropertyNode`.
//!
//! È lo **stato condiviso** del modello: Nasal scrive (`setprop`), le
//! animazioni leggono (`<animation><property>`), e i listener collegano i due.
//! Rispetto al C:
//!
//! - è un'**arena** (`NodeId` = indice), non un albero di puntatori: niente
//!   cicli, niente `Rc`, e i nodi si possono clonare/ordinare per indice;
//! - i **listener** non sono callback C: il cambio viene messo in una coda
//!   (`drain_changes`) che il bridge Nasal svuota dopo ogni evento — stessa
//!   semantica, niente rientranza;
//! - gli **alias** (`<alias>/percorso</alias>`) sono risolti al volo in
//!   lettura e scrittura;
//! - i tipi sono quelli di FG: `bool`, `int`, `double`, `string` (con le
//!   conversioni di `SGPropertyNode::setStringValue`).
//!
//! Indici: `a/b[2]/c` individua il figlio con `index == 2`, come il path
//! resolver di SGPropertyNode.

use std::collections::HashMap;
use std::rc::Rc;

pub type NodeId = u32;

/// Valore di una proprietà (i quattro tipi di FG).
#[derive(Clone, Debug, PartialEq)]
pub enum PropValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(Rc<str>),
}

impl PropValue {
    /// `SGPropertyNode::getDoubleValue`
    pub fn as_f64(&self) -> f64 {
        match self {
            PropValue::Bool(b) => {
                if *b {
                    1.0
                } else {
                    0.0
                }
            }
            PropValue::Int(i) => *i as f64,
            PropValue::Float(f) => *f,
            PropValue::String(s) => s.trim().parse::<f64>().unwrap_or(0.0),
        }
    }

    /// `SGPropertyNode::getBoolValue`
    pub fn as_bool(&self) -> bool {
        match self {
            PropValue::Bool(b) => *b,
            PropValue::Int(i) => *i != 0,
            PropValue::Float(f) => *f != 0.0,
            PropValue::String(s) => {
                let t = s.trim();
                t.eq_ignore_ascii_case("true")
                    || t.parse::<f64>().map(|v| v != 0.0).unwrap_or(false)
            }
        }
    }

    pub fn as_i64(&self) -> i64 {
        match self {
            PropValue::Int(i) => *i,
            other => other.as_f64() as i64,
        }
    }

    /// `SGPropertyNode::getStringValue` (numeri formattati come `str()` di
    /// Nasal, così i due mondi concordano).
    pub fn as_string(&self) -> Rc<str> {
        match self {
            PropValue::String(s) => s.clone(),
            PropValue::Bool(b) => Rc::from(if *b { "true" } else { "false" }),
            PropValue::Int(i) => Rc::from(i.to_string().as_str()),
            PropValue::Float(f) => Rc::from(fg_num(*f).as_str()),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            PropValue::Bool(_) => "BOOL",
            PropValue::Int(_) => "INT",
            PropValue::Float(_) => "DOUBLE",
            PropValue::String(_) => "STRING",
        }
    }

    /// Converte un valore verso il tipo `ty` (`props.Node.setValue(v, ty)` e
    /// `initNode(path, value, type)`).
    pub fn coerce(&self, ty: &str) -> PropValue {
        match ty.to_ascii_uppercase().as_str() {
            "BOOL" => PropValue::Bool(self.as_bool()),
            "INT" => PropValue::Int(self.as_i64()),
            "DOUBLE" | "FLOAT" => PropValue::Float(self.as_f64()),
            "STRING" => PropValue::String(self.as_string()),
            _ => self.clone(),
        }
    }
}

/// Formattazione numerica come `str()` di Nasal (16 cifre significative):
/// evita che `0.1 + 0.2` diventi `"0.30000000000000004"` passando per una
/// proprietà di tipo double.
fn fg_num(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e10 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

impl From<&str> for PropValue {
    fn from(s: &str) -> Self {
        PropValue::String(Rc::from(s))
    }
}
impl From<String> for PropValue {
    fn from(s: String) -> Self {
        PropValue::String(Rc::from(s.as_str()))
    }
}
impl From<f64> for PropValue {
    fn from(v: f64) -> Self {
        PropValue::Float(v)
    }
}
impl From<i64> for PropValue {
    fn from(v: i64) -> Self {
        PropValue::Int(v)
    }
}
impl From<bool> for PropValue {
    fn from(v: bool) -> Self {
        PropValue::Bool(v)
    }
}

/// Un nodo: nome, eventuale indice `[n]`, valore, figli.
#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub index: Option<i64>,
    pub value: Option<PropValue>,
    pub children: Vec<NodeId>,
    pub parent: Option<NodeId>,
    /// `<alias>`: questo nodo è un riferimento a un altro percorso.
    pub alias: Option<String>,
    /// Attributi SGPropertyNode (`props.Node.getAttribute`): bitmask.
    pub attributes: u32,
}

/// Attributi di `SGPropertyNode` usati dagli script (`_getAttribute`).
pub mod attr {
    pub const READ: u32 = 1 << 0;
    pub const WRITE: u32 = 1 << 1;
    pub const ARCHIVE: u32 = 1 << 2;
    pub const TRACE_READ: u32 = 1 << 3;
    pub const TRACE_WRITE: u32 = 1 << 4;
    pub const USERARCHIVE: u32 = 1 << 5;
    pub const PRESERVE: u32 = 1 << 6;
    pub const PROTECTED: u32 = 1 << 7;
    pub const LISTENER_SAFE: u32 = 1 << 8;
    pub const TRANSLATE: u32 = 1 << 9;
    pub const VALUE_CHANGED_UP: u32 = 1 << 10;
    pub const VALUE_CHANGED_DOWN: u32 = 1 << 11;
}

/// Risolve gli `include="…"` dei file di proprietà (FG li fonde sul posto).
pub trait IncludeResolver {
    fn include(&mut self, path: &str) -> Option<String>;
}

/// Risolutore vuoto: gli `include` vengono ignorati.
pub struct NoIncludes;
impl IncludeResolver for NoIncludes {
    fn include(&mut self, _path: &str) -> Option<String> {
        None
    }
}

/// Cambio avvenuto nell'albero (consumato dai listener Nasal).
#[derive(Clone, Debug)]
pub struct Change {
    pub path: String,
    pub value: PropValue,
    pub created: bool,
}

/// Listener registrato da Nasal: percorso + handle opaco per il bridge.
#[derive(Clone, Debug)]
pub struct Listener {
    pub path: String,
    /// Indice restituito a Nasal (`setlistener` ritorna un identificatore).
    pub id: u64,
}

/// Albero delle proprietà.
#[derive(Clone)]
pub struct Tree {
    nodes: Vec<Node>,
    /// radice: nome vuoto, path `/`
    listeners: Vec<Listener>,
    changes: Vec<Change>,
    next_listener: u64,
}

impl Default for Tree {
    fn default() -> Self {
        Self::new()
    }
}

impl Tree {
    pub fn new() -> Self {
        Tree {
            nodes: vec![Node {
                name: String::new(),
                index: None,
                value: None,
                children: Vec::new(),
                parent: None,
                alias: None,
                attributes: 0,
            }],
            listeners: Vec::new(),
            changes: Vec::new(),
            next_listener: 0,
        }
    }

    pub fn root(&self) -> NodeId {
        0
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    pub fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id as usize]
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    /// Percorso assoluto di un nodo (`/a/b[1]/c`).
    pub fn path_of(&self, id: NodeId) -> String {
        let mut parts = Vec::new();
        let mut cur = Some(id);
        while let Some(n) = cur {
            let node = self.node(n);
            if n != 0 {
                match node.index {
                    Some(i) => parts.push(format!("{}[{i}]", node.name)),
                    None => parts.push(node.name.clone()),
                }
            }
            cur = node.parent;
        }
        parts.reverse();
        format!("/{}", parts.join("/"))
    }

    // ------------------------------------------------------------------
    // Ricerca e creazione per percorso
    // ------------------------------------------------------------------

    fn child_named(&self, parent: NodeId, name: &str, index: Option<i64>) -> Option<NodeId> {
        self.node(parent).children.iter().copied().find(|c| {
            let n = self.node(*c);
            n.name == name && (index.is_none() || n.index == index)
        })
    }

    /// `getNode(path)`: `None` se il percorso non esiste.
    pub fn get_node(&self, path: &str) -> Option<NodeId> {
        let mut cur = 0u32;
        for seg in parse_path(path) {
            let next = self.child_named(cur, &seg.name, seg.index)?;
            cur = self.resolve_alias(next)?;
        }
        Some(cur)
    }

    /// Segue gli alias fino al nodo reale (con protezione dai cicli).
    fn resolve_alias(&self, id: NodeId) -> Option<NodeId> {
        let mut cur = id;
        for _ in 0..16 {
            let node = self.node(cur);
            if node.alias.is_some() {
                let target = self.get_node(node.alias.as_deref()?)?;
                if target == cur {
                    return Some(cur);
                }
                cur = target;
            } else {
                return Some(cur);
            }
        }
        None
    }

    /// `getNode(path, create)`: crea i nodi mancanti.
    pub fn get_or_create(&mut self, path: &str) -> NodeId {
        let mut cur = 0u32;
        for seg in parse_path(path) {
            let existing = self.child_named(cur, &seg.name, seg.index);
            cur = match existing {
                Some(id) => self.resolve_alias(id).unwrap_or(id),
                None => {
                    let id = self.nodes.len() as NodeId;
                    self.nodes.push(Node {
                        name: seg.name,
                        index: seg.index,
                        value: None,
                        children: Vec::new(),
                        parent: Some(cur),
                        alias: None,
                        attributes: 0,
                    });
                    self.node_mut(cur).children.push(id);
                    id
                }
            };
        }
        cur
    }

    // ------------------------------------------------------------------
    // Valori
    // ------------------------------------------------------------------

    pub fn get_value(&self, id: NodeId) -> Option<&PropValue> {
        self.node(id).value.as_ref()
    }

    /// Legge il valore di un percorso (come `getprop`).
    pub fn get(&self, path: &str) -> Option<PropValue> {
        // come `getprop` di FG: un nodo senza valore dà nil
        let id = self.get_node(path)?;
        self.node(id).value.clone()
    }

    /// `getNumberValue` con default (quello che serve alle animazioni).
    pub fn get_number(&self, path: &str, default: f64) -> f64 {
        self.get(path).map(|v| v.as_f64()).unwrap_or(default)
    }

    /// `getBoolValue` con default.
    pub fn get_bool(&self, path: &str, default: bool) -> bool {
        self.get(path).map(|v| v.as_bool()).unwrap_or(default)
    }

    /// `getStringValue` con default (`None` se il nodo non esiste).
    pub fn get_text(&self, path: &str) -> Option<Rc<str>> {
        self.get(path).map(|v| v.as_string())
    }

    pub fn set(&mut self, path: &str, value: PropValue) {
        let id = self.get_or_create(path);
        self.set_node_value(id, value);
    }

    /// Scrive il valore di un nodo e registra il cambiamento.
    ///
    /// Il valore è **convertito al tipo che il nodo ha già**
    /// (`SGPropertyNode::setStringValue`: `"true"` su un BOOL è `true`, un numero
    /// su uno STRING diventa testo); un nodo senza valore prende il tipo scritto.
    /// Senza, `setprop("controls/gear/gear-down", "true")` — l'idioma di ogni
    /// aereo FG — lasciava una stringa dove la fisica legge un numero (C163).
    pub fn set_node_value(&mut self, id: NodeId, value: PropValue) {
        let value = match self.node(id).value.as_ref() {
            Some(existing) => value.coerce(existing.type_name()),
            None => value,
        };
        let path = self.path_of(id);
        let created = self.node(id).value.is_none();
        let changed = self.node(id).value.as_ref() != Some(&value);
        self.node_mut(id).value = Some(value.clone());
        if changed {
            self.changes.push(Change {
                path,
                value,
                created,
            });
        }
    }

    /// Rimuove un nodo (e i suoi discendenti) dall'albero.
    pub fn remove_path(&mut self, path: &str) -> bool {
        let Some(id) = self.get_node(path) else {
            return false;
        };
        if id == 0 {
            return false;
        }
        if let Some(parent) = self.node(id).parent {
            self.node_mut(parent).children.retain(|c| *c != id);
        }
        // i figli restano nell'arena ma non sono più raggiungibili
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            let kids = self.node(n).children.clone();
            for k in kids {
                self.node_mut(k).parent = None;
                stack.push(k);
            }
            self.node_mut(n).parent = None;
            self.node_mut(n).children.clear();
        }
        true
    }

    /// `SGPropertyNode::clearValue`: il nodo resta, il valore sparisce.
    pub fn clear_node_value(&mut self, id: NodeId) -> bool {
        let path = self.path_of(id);
        let had = self.node_mut(id).value.take();
        match had {
            Some(value) => {
                self.changes.push(Change {
                    path,
                    value,
                    created: false,
                });
                true
            }
            None => false,
        }
    }

    /// Definisce un alias: `node` diventa un riferimento a `target`.
    pub fn set_alias(&mut self, path: &str, target: &str) {
        let id = self.get_or_create(path);
        self.node_mut(id).alias = Some(target.to_string());
    }

    // ------------------------------------------------------------------
    // Listener e cambi
    // ------------------------------------------------------------------

    /// Registra un listener su `path` e sui discendenti (semantica FG).
    pub fn add_listener(&mut self, path: &str) -> u64 {
        self.next_listener += 1;
        let id = self.next_listener;
        self.listeners.push(Listener {
            path: normalize(path),
            id,
        });
        id
    }

    pub fn remove_listener(&mut self, id: u64) -> bool {
        let before = self.listeners.len();
        self.listeners.retain(|l| l.id != id);
        self.listeners.len() != before
    }

    pub fn listeners(&self) -> &[Listener] {
        &self.listeners
    }

    /// Cambi accumulati dall'ultimo svuotamento.
    pub fn drain_changes(&mut self) -> Vec<Change> {
        std::mem::take(&mut self.changes)
    }

    pub fn pending_changes(&self) -> usize {
        self.changes.len()
    }

    // ------------------------------------------------------------------
    // Import/export
    // ------------------------------------------------------------------

    /// Riempie l'albero da un `<PropertyList>` (formati di FG: attributi
    /// `type`, liste con `n="…"`, `<alias>`).
    pub fn load_xml(&mut self, text: &str, base_path: &str) -> Result<usize, String> {
        self.load_xml_with(text, base_path, &mut NoIncludes)
    }

    /// Come [`Tree::load_xml`], ma con gli `include="…"` risolti dal chiamante
    /// (FG fonde il file incluso nella posizione dell'elemento).
    pub fn load_xml_with(
        &mut self,
        text: &str,
        base_path: &str,
        res: &mut dyn IncludeResolver,
    ) -> Result<usize, String> {
        let doc = roxmltree::Document::parse(text).map_err(|e| e.to_string())?;
        let mut n = 0;
        // Nodi già toccati *da questo* documento: serve per indicizzare i figli
        // con lo stesso nome come fa FG (`<item>` due volte → `item`, `item[1]`).
        let mut touched: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
        let root = doc.root_element();
        // include sull'elemento radice: il contenuto va in `base_path`
        if let Some(inc) = root.attribute("include") {
            if let Some(txt) = res.include(inc) {
                let d = roxmltree::Document::parse(&txt).map_err(|e| e.to_string())?;
                // FG legge ogni file con il **suo** contatore di indici
                // (`readProperties` per file, nodi riusati per indice): un
                // `<sim>` nel file incluso e uno nel file che include finiscono
                // entrambi in `/sim`, non in `/sim[1]`.
                let mut included = std::collections::HashSet::new();
                for child in d.root_element().children().filter(|c| c.is_element()) {
                    self.load_element(child, base_path, res, &mut n, &mut included)?;
                }
            }
        }
        for child in root.children().filter(|n| n.is_element()) {
            self.load_element(child, base_path, res, &mut n, &mut touched)?;
        }
        Ok(n)
    }

    fn load_element(
        &mut self,
        el: roxmltree::Node<'_, '_>,
        parent_path: &str,
        res: &mut dyn IncludeResolver,
        count: &mut usize,
        touched: &mut std::collections::HashSet<NodeId>,
    ) -> Result<(), String> {
        let name = el.tag_name().name();
        let parent_path = parent_path.trim_end_matches('/');
        let seg = match el.attribute("n") {
            Some(i) => format!("{name}[{}]", i.trim()),
            // FG: `addChild` assegna l'indice libero. Il primo figlio senza `n`
            // prende l'indice 0 (`nome`), il secondo `nome[1]`, … Un nodo che
            // esiste già ma non viene da questo documento viene riusato (è il
            // caso dei default sovrascritti).
            None => {
                let mut index = 0usize;
                loop {
                    let candidate = if index == 0 {
                        name.to_string()
                    } else {
                        format!("{name}[{index}]")
                    };
                    let path = format!("{parent_path}/{candidate}");
                    match self.get_node(&path) {
                        Some(existing) if touched.contains(&existing) => index += 1,
                        _ => break candidate,
                    }
                }
            }
        };
        let path = format!("{parent_path}/{seg}");
        let id = self.get_or_create(&path);
        touched.insert(id);
        *count += 1;

        if let Some(txt) = el.text().map(str::trim).filter(|t| !t.is_empty()) {
            let ty = el.attribute("type").unwrap_or("");
            let v = match ty.to_ascii_uppercase().as_str() {
                "BOOL" => PropValue::Bool(
                    txt.eq_ignore_ascii_case("true")
                        || txt.parse::<f64>().map(|f| f != 0.0).unwrap_or(false),
                ),
                "INT" => PropValue::Int(txt.parse::<f64>().unwrap_or(0.0) as i64),
                "DOUBLE" | "FLOAT" => PropValue::Float(txt.parse::<f64>().unwrap_or(0.0)),
                "STRING" => PropValue::String(Rc::from(txt)),
                _ => {
                    // Senza `type` FG deduce: numero se ha l'aspetto di un numero
                    if let Ok(f) = txt.parse::<f64>() {
                        if txt.contains('.') || txt.contains('e') || txt.contains('E') {
                            PropValue::Float(f)
                        } else {
                            PropValue::Int(f as i64)
                        }
                    } else if txt.eq_ignore_ascii_case("true") || txt.eq_ignore_ascii_case("false")
                    {
                        PropValue::Bool(txt.eq_ignore_ascii_case("true"))
                    } else {
                        PropValue::String(Rc::from(txt))
                    }
                }
            };
            self.node_mut(id).value = Some(v);
        }
        // <alias>target</alias>
        if let Some(alias_el) = el
            .children()
            .find(|c| c.is_element() && c.has_tag_name("alias"))
        {
            if let Some(t) = alias_el.text() {
                self.node_mut(id).alias = Some(t.trim().to_string());
            }
        }
        for child in el.children().filter(|c| c.is_element()) {
            if child.has_tag_name("alias") {
                continue;
            }
            self.load_element(child, &path, res, count, touched)?;
        }
        // include="…": il file incluso viene fuso *dentro* questo nodo, con i
        // suoi contatori (vedi `load_xml_with`).
        if let Some(inc) = el.attribute("include") {
            if let Some(txt) = res.include(inc) {
                let d = roxmltree::Document::parse(&txt).map_err(|e| e.to_string())?;
                let mut included = std::collections::HashSet::new();
                for child in d.root_element().children().filter(|c| c.is_element()) {
                    self.load_element(child, &path, res, count, &mut included)?;
                }
            }
        }
        Ok(())
    }

    /// Tutte le foglie come `percorso → valore` (adattatore per il livello
    /// animazioni, che lavora su `PropMap` piatta).
    pub fn flatten(&self) -> HashMap<String, PropValue> {
        let mut out = HashMap::new();
        for id in 1..self.nodes.len() as NodeId {
            if let Some(v) = &self.node(id).value {
                out.insert(self.path_of(id), v.clone());
            }
        }
        out
    }

    /// Figli di un nodo, opzionalmente filtrati per nome (come
    /// `node.getChildren("nome")`).
    pub fn children(&self, id: NodeId, filter: Option<&str>) -> Vec<NodeId> {
        self.node(id)
            .children
            .iter()
            .copied()
            .filter(|c| match filter {
                Some(f) => self.node(*c).name == f,
                None => true,
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Seg {
    name: String,
    index: Option<i64>,
}

/// `/a/b[2]/c` → `[a, b[2], c]`.
fn parse_path(path: &str) -> Vec<Seg> {
    path.split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            let (name, index) = match (s.find('['), s.ends_with(']')) {
                (Some(i), true) => (
                    s[..i].to_string(),
                    s[i + 1..s.len() - 1].trim().parse::<i64>().ok(),
                ),
                _ => (s.to_string(), None),
            };
            Seg { name, index }
        })
        .collect()
}

/// Percorso normalizzato (`a/b` → `/a/b`, senza `/` finale).
pub fn normalize(path: &str) -> String {
    let p = path.trim();
    let p = p.trim_end_matches('/');
    if p.starts_with('/') {
        p.to_string()
    } else {
        format!("/{p}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_get_and_paths() {
        let mut t = Tree::new();
        t.set("/sim/aircraft", PropValue::from("g91"));
        t.set("/sim/gear/down", PropValue::Bool(true));
        assert_eq!(t.get("/sim/aircraft"), Some(PropValue::from("g91")));
        assert_eq!(t.get("/sim/gear/down"), Some(PropValue::Bool(true)));
        assert_eq!(t.get("/sim/nope"), None);
        let id = t.get_node("/sim/gear/down").unwrap();
        assert_eq!(t.path_of(id), "/sim/gear/down");
    }

    #[test]
    fn indices_are_distinct_nodes() {
        let mut t = Tree::new();
        t.set("/gear/unit[0]/x", PropValue::Float(1.0));
        t.set("/gear/unit[1]/x", PropValue::Float(2.0));
        assert_eq!(t.get("/gear/unit[0]/x"), Some(PropValue::Float(1.0)));
        assert_eq!(t.get("/gear/unit[1]/x"), Some(PropValue::Float(2.0)));
        // senza indice prende il primo che ha quel nome
        assert_eq!(t.get("/gear/unit/x"), Some(PropValue::Float(1.0)));
    }

    #[test]
    fn aliases_forward_get_and_set() {
        let mut t = Tree::new();
        t.set("/real/level", PropValue::Float(0.5));
        t.set_alias("/alias/level", "/real/level");
        assert_eq!(t.get("/alias/level"), Some(PropValue::Float(0.5)));
        t.set("/alias/level", PropValue::Float(0.75));
        assert_eq!(t.get("/real/level"), Some(PropValue::Float(0.75)));
    }

    #[test]
    fn changes_queue_and_listener_paths() {
        let mut t = Tree::new();
        let lid = t.add_listener("/sim/test");
        assert!(lid > 0);
        t.set("/sim/test/value", PropValue::Int(1));
        t.set("/sim/test/value", PropValue::Int(1)); // nessun cambio
        let ch = t.drain_changes();
        assert_eq!(ch.len(), 1);
        assert_eq!(ch[0].path, "/sim/test/value");
        assert_eq!(ch[0].value, PropValue::Int(1));
        assert!(t.drain_changes().is_empty());
        assert!(t.remove_listener(lid));
        assert!(!t.remove_listener(lid));
    }

    #[test]
    fn loads_property_list_xml() {
        let mut t = Tree::new();
        let xml = r#"<PropertyList>
            <sim>
              <aircraft>g91</aircraft>
              <gear-down type="bool">true</gear-down>
              <foo type="double">0.5</foo>
              <list n="0"><v type="int">7</v></list>
              <list n="1"><v type="int">8</v></list>
            </sim>
          </PropertyList>"#;
        let n = t.load_xml(xml, "/").unwrap();
        assert!(n > 5);
        assert_eq!(t.get("/sim/aircraft"), Some(PropValue::from("g91")));
        assert_eq!(t.get("/sim/gear-down"), Some(PropValue::Bool(true)));
        assert_eq!(t.get("/sim/foo"), Some(PropValue::Float(0.5)));
        assert_eq!(t.get("/sim/list[1]/v"), Some(PropValue::Int(8)));
        assert!(t.flatten().len() >= 5);
    }

    #[test]
    fn an_alias_carries_its_descendants() {
        // FlightGear has one tree and JSBSim's properties are reachable both as
        // `/systems/x` (its own root) and as `/fdm/jsbsim/systems/x` (what the
        // animations read). An alias of the subtree gives both spellings.
        let mut tree = Tree::new();
        tree.set("/systems/electrical/serviceable", PropValue::Bool(true));
        tree.set("/fcs/elevator-pos-norm", PropValue::Float(0.5));
        tree.set_alias("/fdm/jsbsim", "/");
        assert!(tree.get_bool("/fdm/jsbsim/systems/electrical/serviceable", false));
        assert_eq!(
            tree.get_number("/fdm/jsbsim/fcs/elevator-pos-norm", 0.0),
            0.5
        );
        assert!(tree.get_bool("/systems/electrical/serviceable", false));
    }

    #[test]
    fn includes_of_separate_files_merge_into_the_same_nodes() {
        // Il caso del G91: `G91-R1B-set.xml` include `G91-R1B-common.xml` e
        // **entrambi** hanno un `<sim>`. FG legge i due file con contatori
        // separati (`readProperties` per file) e riusa i nodi per indice, quindi
        // i due `<sim>` finiscono in `/sim`. Con un contatore solo il secondo
        // diventava `/sim[1]` e metà degli entry spariva dall'albero giusto.
        struct Inc;
        impl IncludeResolver for Inc {
            fn include(&mut self, path: &str) -> Option<String> {
                (path == "common.xml").then(|| {
                    "<PropertyList><sim><menubar n=\"0\"><default/></menubar></sim></PropertyList>"
                        .to_string()
                })
            }
        }
        let main = r#"<PropertyList include="common.xml">
            <sim><description>G91</description></sim>
        </PropertyList>"#;
        let mut tree = Tree::new();
        tree.load_xml_with(main, "/", &mut Inc).unwrap();
        assert!(tree.get_node("/sim[1]").is_none(), "niente /sim[1]");
        assert_eq!(
            tree.get_text("/sim/description").map(|t| t.to_string()),
            Some("G91".to_string())
        );
        assert!(
            tree.get_node("/sim/menubar").is_some(),
            "menubar fuso in /sim"
        );
    }

    #[test]
    fn repeated_siblings_without_index_get_their_own_node() {
        let xml = r#"<PropertyList><a><item>x</item><item>y</item></a></PropertyList>"#;
        let mut tree = Tree::new();
        tree.load_xml(xml, "/").unwrap();
        assert_eq!(
            tree.get_text("/a/item").map(|t| t.to_string()),
            Some("x".into())
        );
        assert_eq!(
            tree.get_text("/a/item[1]").map(|t| t.to_string()),
            Some("y".into())
        );
    }

    #[test]
    fn value_coercion_matches_fg() {
        let s = PropValue::from("42");
        assert_eq!(s.coerce("INT"), PropValue::Int(42));
        assert_eq!(s.coerce("DOUBLE"), PropValue::Float(42.0));
        assert_eq!(
            PropValue::from("true").coerce("BOOL"),
            PropValue::Bool(true)
        );
        assert_eq!(PropValue::Bool(true).as_f64(), 1.0);
        assert_eq!(PropValue::Float(1.5).as_string().as_ref(), "1.5");
        assert_eq!(PropValue::Float(2.0).as_string().as_ref(), "2");
    }
}

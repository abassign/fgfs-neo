//! Livello **basso** del modulo `props` (porting di `nasal-props.cxx`).
//!
//! In FlightGear `fgdata/Nasal/props.nas` costruisce la classe `props.Node`
//! (con tutti i metodi comodi) sopra queste funzioni C, che lavorano sul
//! *ghost* del nodo e su un vettore di argomenti:
//!
//! ```nasal
//! getValue : func _getValue(me._g, arg),
//! setValue : func _setValue(me._g, arg),
//! ```
//!
//! Qui c'è la stessa superficie (`_globals`, `_getValue`, `_setValue`,
//! `_getChild`, `_addChild`, `_setValues`, `_alias`, …): serve a eseguire i
//! moduli Nasal di fgdata (`props.nas`, `globals.nas`, `io.nas`, `std.nas`,
//! `modules.nas`) invece di reimplementarli.
//!
//! Convenzioni riprese dal C:
//! - `argv` (secondo argomento) è **sempre un vettore**;
//! - diverse funzioni accettano un primo argomento stringa = percorso
//!   relativo al nodo (`MOVETARGET`), con creazione a seconda della funzione;
//! - i valori scalari restano `number`/`string`, `nil` cancella il valore.

use std::rc::Rc;

use fg_nasal::Value;
use fg_props::{PropValue, attr};

use crate::nasal_host::{FgNasalHost, NODE_TAG, from_prop, to_prop};

/// Nodo dal primo argomento (`NODEARG`).
fn node_arg(args: &[Value]) -> Option<u32> {
    match args.first().and_then(|v| v.ghost_id()) {
        Some(g) if g.tag == NODE_TAG => Some(g.id as u32),
        _ => None,
    }
}

/// Vettore di argomenti (`argv`).
fn argv_of(args: &[Value]) -> Vec<Value> {
    match args.get(1) {
        Some(Value::Vec(v)) => v.borrow().clone(),
        _ => Vec::new(),
    }
}

fn ghost(id: u32) -> Value {
    Value::ghost(NODE_TAG, id as u64)
}

fn string_arg(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::Str(s)) => Some(s.to_string()),
        _ => None,
    }
}

fn num_arg(v: Option<&Value>) -> Option<f64> {
    v.and_then(|v| match v {
        Value::Nil => None,
        other => other.to_num_value(),
    })
}

fn truthy(v: Option<&Value>) -> bool {
    v.and_then(|v| v.truthy()).unwrap_or(false)
}

fn attr_bit(name: &str) -> Option<u32> {
    Some(match name {
        "readable" => attr::READ,
        "writable" => attr::WRITE,
        "archive" => attr::ARCHIVE,
        "trace-read" => attr::TRACE_READ,
        "trace-write" => attr::TRACE_WRITE,
        "userarchive" => attr::USERARCHIVE,
        "preserve" => attr::PRESERVE,
        "protected" => attr::PROTECTED,
        "listener-safe" => attr::LISTENER_SAFE,
        "translate" => attr::TRANSLATE,
        "value-changed-up" => attr::VALUE_CHANGED_UP,
        "value-changed-down" => attr::VALUE_CHANGED_DOWN,
        _ => return None,
    })
}

/// `MOVETARGET`: se `argv[0]` è una stringa è un percorso relativo al nodo.
fn move_to(
    host: &mut FgNasalHost,
    node: &mut u32,
    argv: &mut Vec<Value>,
    create: bool,
    need: usize,
) -> Result<bool, String> {
    if argv.len() > need {
        if let Some(rel) = argv.first().and_then(|v| v.as_str()).map(str::to_string) {
            let path = host.join(*node, &rel);
            match host.tree.get_node(&path) {
                Some(id) => {
                    *node = id;
                    argv.remove(0);
                    return Ok(true);
                }
                None if create => {
                    *node = host.tree.get_or_create(&path);
                    argv.remove(0);
                    return Ok(true);
                }
                None => return Ok(false),
            }
        }
    }
    Ok(true)
}

impl FgNasalHost {
    /// Esegue una funzione del livello basso. `None` = nome non gestito qui.
    pub(crate) fn lowlevel(&mut self, name: &str, args: &[Value]) -> Option<Result<Value, String>> {
        Some(self.lowlevel_inner(name, args))
    }

    fn lowlevel_inner(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        // `_globals` e `_new` non prendono un nodo
        match name {
            "_globals" => return Ok(ghost(self.tree.root())),
            "_new" => {
                self.detached += 1;
                let path = format!("{}/nodes/new{}", self.log_prefix, self.detached);
                let id = self.tree.get_or_create(&path);
                return Ok(ghost(id));
            }
            _ => {}
        }

        let Some(mut node) = node_arg(args) else {
            return Err(format!("bad argument to props function ({name})"));
        };
        let mut argv = argv_of(args);

        match name {
            // ---------------- informazioni ----------------
            "_getType" => {
                if !move_to(self, &mut node, &mut argv, false, 0)? {
                    return Ok(Value::Nil);
                }
                let t = match self.tree.get_value(node) {
                    Some(v) => v.type_name(),
                    None if self.tree.node(node).alias.is_some() => "ALIAS",
                    None => "NONE",
                };
                Ok(Value::str(t))
            }
            "_isNumeric" => {
                if !move_to(self, &mut node, &mut argv, false, 0)? {
                    return Ok(Value::Num(0.0));
                }
                Ok(Value::Num(match self.tree.get_value(node) {
                    Some(PropValue::Int(_)) | Some(PropValue::Float(_)) => 1.0,
                    _ => 0.0,
                }))
            }
            "_isInt" => {
                if !move_to(self, &mut node, &mut argv, false, 0)? {
                    return Ok(Value::Num(0.0));
                }
                Ok(Value::Num(match self.tree.get_value(node) {
                    Some(PropValue::Int(_)) => 1.0,
                    _ => 0.0,
                }))
            }
            "_getName" => Ok(Value::str(&self.tree.node(node).name.clone())),
            "_getIndex" => Ok(Value::Num(self.tree.node(node).index.unwrap_or(0) as f64)),
            "_getParent" => Ok(match self.tree.node(node).parent {
                Some(p) => ghost(p),
                None => Value::Nil,
            }),
            "_location" => Ok(Value::str(&self.tree.path_of(node))),
            "_equals" => {
                let rhs = argv.first().and_then(|v| v.ghost_id());
                Ok(Value::Num(if rhs.map(|g| g.id as u32) == Some(node) {
                    1.0
                } else {
                    0.0
                }))
            }
            "_getAttribute" => {
                if argv.is_empty() {
                    return Ok(Value::Num(self.tree.node(node).attributes as f64));
                }
                if !move_to(self, &mut node, &mut argv, false, 1)? {
                    return Ok(Value::Nil);
                }
                let Some(key) = string_arg(argv.first()) else {
                    return Ok(Value::Nil);
                };
                let n = self.tree.node(node);
                Ok(Value::Num(match key.as_str() {
                    "children" => n.children.len() as f64,
                    "listeners" => 0.0,
                    "references" => 0.0,
                    "tied" => 0.0,
                    "alias" => {
                        if n.alias.is_some() {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    "last" => 0.0,
                    other => match attr_bit(other) {
                        Some(bit) => {
                            if n.attributes & bit != 0 {
                                1.0
                            } else {
                                0.0
                            }
                        }
                        None => return Err(format!("props.getAttribute() invalid: {other}")),
                    },
                }))
            }
            "_setAttribute" => {
                if !move_to(self, &mut node, &mut argv, false, 2)? {
                    return Ok(Value::Nil);
                }
                let before = self.tree.node(node).attributes;
                if argv.len() == 1 {
                    if let Some(bits) = num_arg(argv.first()) {
                        self.tree.node_mut(node).attributes = (bits as u32) & !attr::PROTECTED;
                        return Ok(Value::Num(before as f64));
                    }
                }
                let Some(key) = string_arg(argv.first()) else {
                    return Ok(Value::Nil);
                };
                let Some(bit) = attr_bit(&key) else {
                    return Err("props.setAttribute() with invalid attribute".into());
                };
                let on = truthy(argv.get(1));
                let a = &mut self.tree.node_mut(node).attributes;
                let old = *a & bit != 0;
                if on {
                    *a |= bit;
                } else {
                    *a &= !bit;
                }
                Ok(Value::Num(if old { 1.0 } else { 0.0 }))
            }
            // ---------------- valori ----------------
            "_getValue" => {
                if !move_to(self, &mut node, &mut argv, false, 0)? {
                    return Ok(Value::Nil);
                }
                Ok(match self.tree.get_value(node) {
                    Some(v) => from_prop(v),
                    None => Value::Nil,
                })
            }
            "_setValue" => {
                if !move_to(self, &mut node, &mut argv, true, 1)? {
                    return Ok(Value::Nil);
                }
                let v = argv.first().cloned().unwrap_or(Value::Nil);
                self.set_value(node, &v)?;
                Ok(Value::Num(1.0))
            }
            "_setValues" => {
                if !move_to(self, &mut node, &mut argv, false, 1)? {
                    return Ok(Value::Nil);
                }
                let Some(Value::Hash(h)) = argv.first().cloned() else {
                    return Err("props.setValues() with non-hash".into());
                };
                let pairs: Vec<(String, Value)> = h
                    .borrow()
                    .iter()
                    .into_iter()
                    .filter_map(|(k, v)| match k {
                        fg_nasal::value::Key::Str(s) => Some((s.to_string(), v.clone())),
                        fg_nasal::value::Key::Num(_) => None,
                    })
                    .collect();
                for (k, v) in pairs {
                    self.set_children(node, &k, &v)?;
                }
                Ok(Value::Num(1.0))
            }
            "_setIntValue" => {
                if !move_to(self, &mut node, &mut argv, true, 1)? {
                    return Ok(Value::Nil);
                }
                let Some(n) = num_arg(argv.first()) else {
                    return Err("props.setIntValue() with non-number".into());
                };
                self.tree.set_node_value(node, PropValue::Int(n as i64));
                Ok(Value::Num(1.0))
            }
            "_setBoolValue" => {
                if !move_to(self, &mut node, &mut argv, true, 1)? {
                    return Ok(Value::Nil);
                }
                let on = truthy(argv.first());
                self.tree.set_node_value(node, PropValue::Bool(on));
                Ok(Value::Num(1.0))
            }
            "_toggleBoolValue" => {
                if !move_to(self, &mut node, &mut argv, false, 0)? {
                    return Ok(Value::Nil);
                }
                if !matches!(self.tree.get_value(node), Some(PropValue::Bool(_))) {
                    return Err("props.toggleBoolValue() on non-bool prop".into());
                }
                let on = self
                    .tree
                    .get_value(node)
                    .map(|v| v.as_bool())
                    .unwrap_or(false);
                self.tree.set_node_value(node, PropValue::Bool(!on));
                Ok(Value::Num(1.0))
            }
            "_setDoubleValue" => {
                if !move_to(self, &mut node, &mut argv, true, 1)? {
                    return Ok(Value::Nil);
                }
                let Some(n) = num_arg(argv.first()) else {
                    return Err("props.setDoubleValue() with non-number".into());
                };
                if n.is_nan() {
                    return Err("props.setDoubleValue() passed a NaN".into());
                }
                self.tree.set_node_value(node, PropValue::Float(n));
                Ok(Value::Num(1.0))
            }
            "_adjustValue" => {
                if !move_to(self, &mut node, &mut argv, false, 1)? {
                    return Ok(Value::Nil);
                }
                let Some(delta) = num_arg(argv.first()) else {
                    return Err("props.adjustValue() with non-number".into());
                };
                let Some(current) = self.tree.get_value(node).cloned() else {
                    return Err("props.adjustValue() called on non-numeric type".into());
                };
                if !matches!(
                    current,
                    PropValue::Bool(_) | PropValue::Int(_) | PropValue::Float(_)
                ) {
                    return Err("props.adjustValue() called on non-numeric type".into());
                }
                self.tree
                    .set_node_value(node, PropValue::Float(current.as_f64() + delta));
                Ok(Value::Num(1.0))
            }
            "_setChildren" => {
                if !move_to(self, &mut node, &mut argv, false, 2)? {
                    return Ok(Value::Nil);
                }
                let Some(nm) = string_arg(argv.first()) else {
                    return Ok(Value::Nil);
                };
                let v = argv.get(1).cloned().unwrap_or(Value::Nil);
                self.set_children(node, &nm, &v)?;
                Ok(Value::Num(1.0))
            }
            // ---------------- figli ----------------
            "_getChild" => {
                let Some(nm) = string_arg(argv.first()) else {
                    return Ok(Value::Nil);
                };
                let idx = num_arg(argv.get(1));
                let create = truthy(argv.get(2));
                // `SGPropertyNode::getChild(name, index)`: l'indice **0** è il
                // primo figlio con quel nome, che nel nostro albero (e in FG) si
                // chiama `nome`, non `nome[0]`. Con `[0]` il nodo non si trovava
                // e `props.Node.getChild(x, 0)` tornava `nil` — il difetto che
                // faceva fallire `aircraft.nas` (`nodeList`/`getPath`).
                let seg = match idx {
                    Some(0.0) | None => nm,
                    Some(i) => format!("{nm}[{}]", i as i64),
                };
                let path = self.join(node, &seg);
                let id = if create {
                    Some(self.tree.get_or_create(&path))
                } else {
                    self.tree.get_node(&path)
                };
                Ok(match id {
                    Some(id) => ghost(id),
                    None => Value::Nil,
                })
            }
            "_getNode" => {
                let Some(rel) = string_arg(argv.first()) else {
                    return Ok(Value::Nil);
                };
                let create = truthy(argv.get(1));
                let path = self.join(node, &rel);
                let id = if create {
                    Some(self.tree.get_or_create(&path))
                } else {
                    self.tree.get_node(&path)
                };
                Ok(match id {
                    Some(id) => ghost(id),
                    None => Value::Nil,
                })
            }
            "_getChildren" => {
                let filter = string_arg(argv.first());
                let list: Vec<Value> = self
                    .tree
                    .children(node, filter.as_deref())
                    .into_iter()
                    .map(ghost)
                    .collect();
                Ok(Value::vec(list))
            }
            "_addChild" => {
                let Some(nm) = string_arg(argv.first()) else {
                    return Ok(Value::Nil);
                };
                let min_index = num_arg(argv.get(1)).unwrap_or(0.0) as i64;
                let append = argv.get(2).map(|_| truthy(argv.get(2))).unwrap_or(true);
                let id = self.add_child(node, &nm, min_index, append);
                Ok(ghost(id))
            }
            "_addChildren" => {
                let Some(nm) = string_arg(argv.first()) else {
                    return Ok(Value::Nil);
                };
                let count =
                    num_arg(argv.get(1)).ok_or("props.addChildren() missing number of children")?;
                let min_index = num_arg(argv.get(2)).unwrap_or(0.0) as i64;
                let append = argv.get(3).map(|_| truthy(argv.get(3))).unwrap_or(true);
                let mut out = Vec::new();
                for _ in 0..(count as usize) {
                    out.push(ghost(self.add_child(node, &nm, min_index, append)));
                }
                Ok(Value::vec(out))
            }
            "_removeChild" => {
                let Some(nm) = string_arg(argv.first()) else {
                    return Ok(Value::Nil);
                };
                let idx = num_arg(argv.get(1)).unwrap_or(0.0) as i64;
                let path = self.join(node, &format!("{nm}[{idx}]"));
                let id = self.tree.get_node(&path);
                if let Some(id) = id {
                    let p = self.tree.path_of(id);
                    self.tree.remove_path(&p);
                    return Ok(ghost(id));
                }
                Ok(Value::Nil)
            }
            "_removeChildren" => {
                let filter = string_arg(argv.first());
                let kids = self.tree.children(node, filter.as_deref());
                let mut out = Vec::new();
                for k in kids {
                    let p = self.tree.path_of(k);
                    self.tree.remove_path(&p);
                    out.push(ghost(k));
                }
                Ok(Value::vec(out))
            }
            "_removeAllChildren" => {
                let kids = self.tree.children(node, None);
                for k in kids {
                    let p = self.tree.path_of(k);
                    self.tree.remove_path(&p);
                }
                Ok(ghost(node))
            }
            // ---------------- alias ----------------
            "_alias" => {
                let Some(target) = argv.first().cloned() else {
                    return Ok(Value::Nil);
                };
                match target {
                    Value::Str(s) => {
                        self.tree.set_alias(&self.tree.path_of(node), &s);
                        Ok(Value::Num(1.0))
                    }
                    other if other.ghost_id().is_some() => {
                        let tid = other.ghost_id().unwrap().id as u32;
                        let tpath = self.tree.path_of(tid);
                        self.tree.set_alias(&self.tree.path_of(node), &tpath);
                        Ok(Value::Num(1.0))
                    }
                    _ => Err("props.alias() with bad argument".into()),
                }
            }
            "_unalias" => {
                let had = self.tree.node_mut(node).alias.take().is_some();
                Ok(Value::Num(if had { 1.0 } else { 0.0 }))
            }
            "_getAliasTarget" => match &self.tree.node(node).alias {
                Some(t) => {
                    let path = t.clone();
                    Ok(match self.tree.get_node(&path) {
                        Some(id) => ghost(id),
                        None => Value::Nil,
                    })
                }
                None => Ok(Value::Nil),
            },
            other => Err(format!(
                "funzione props di basso livello sconosciuta: {other}"
            )),
        }
    }

    /// `_setValue`: stringa → stringa, numero → double, vettore → 3/4 componenti.
    fn set_value(&mut self, node: u32, v: &Value) -> Result<(), String> {
        match v {
            Value::Nil => {
                self.tree.clear_node_value(node);
                Ok(())
            }
            Value::Vec(items) => {
                let items = items.borrow();
                match items.len() {
                    3 | 4 => {
                        // SGVec3d/4d: qui restano stringhe "x y z" (il renderer
                        // non usa ancora i tipi vettore di FG)
                        let s: Vec<String> = items.iter().map(|i| i.to_string()).collect();
                        self.tree.set_node_value(
                            node,
                            PropValue::String(Rc::from(s.join(" ").as_str())),
                        );
                        Ok(())
                    }
                    _ => Err("props.setValue() vector value has wrong size".into()),
                }
            }
            Value::Num(n) => {
                if n.is_nan() {
                    return Err("props.setValue() passed a NaN".into());
                }
                self.tree.set_node_value(node, PropValue::Float(*n));
                Ok(())
            }
            Value::Str(s) => {
                // se il nodo ha già un tipo numerico, FG converte la stringa
                let v = match self.tree.get_value(node) {
                    Some(existing) if !matches!(existing, PropValue::String(_)) => {
                        to_prop(v).coerce(existing.type_name())
                    }
                    _ => PropValue::String(s.clone()),
                };
                self.tree.set_node_value(node, v);
                Ok(())
            }
            other => Err(format!(
                "props.setValue() called with unsupported value ({})",
                other.type_name()
            )),
        }
    }

    /// `f_setChildrenHelper`: scrive un valore in un figlio per nome;
    /// vettori → `nome[0]…`, hash → figli annidati.
    fn set_children(&mut self, node: u32, name: &str, v: &Value) -> Result<(), String> {
        let path = self.join(node, name);
        let sub = self.tree.get_or_create(&path);
        match v {
            Value::Nil => {}
            Value::Hash(h) => {
                let pairs: Vec<(String, Value)> = h
                    .borrow()
                    .iter()
                    .into_iter()
                    .filter_map(|(k, val)| match k {
                        fg_nasal::value::Key::Str(s) => Some((s.to_string(), val.clone())),
                        fg_nasal::value::Key::Num(_) => None,
                    })
                    .collect();
                for (k, val) in pairs {
                    self.set_children(sub, &k, &val)?;
                }
            }
            Value::Vec(items) => {
                let items = items.borrow().clone();
                for (i, it) in items.iter().enumerate() {
                    self.set_children(node, &format!("{name}[{i}]"), it)?;
                }
            }
            other => {
                self.set_value(sub, other)?;
            }
        }
        Ok(())
    }

    /// `addChild(name, min_index, append)`.
    pub(super) fn add_child(&mut self, node: u32, name: &str, min_index: i64, append: bool) -> u32 {
        let kids = self.tree.children(node, Some(name));
        let next = if append {
            kids.iter()
                .map(|k| self.tree.node(*k).index.unwrap_or(-1))
                .max()
                .map(|m| m + 1)
                .unwrap_or(min_index)
                .max(min_index)
        } else {
            min_index
        };
        let path = self.join(node, &format!("{name}[{next}]"));
        self.tree.get_or_create(&path)
    }
}

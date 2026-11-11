//! Valori Nasal e namespace (scope) a catena.
//!
//! Il modello segue `simgear/nasal/data.h` + `code.c`:
//!
//! - i valori scalari sono numeri `double` e stringhe (niente interi distinti);
//! - vettori e hash sono mutabili e **per riferimento** (`Rc<RefCell<…>>`);
//! - le funzioni sono chiusure: catturano il namespace del frame in cui sono
//!   state create, non una copia delle variabili;
//! - gli scope **non** esistono per blocco (`if`/`for`/`while`): solo le
//!   chiamate di funzione creano un namespace (come `OP_SETLOCAL` in FG);
//! - lookup: namespace locale → catena delle chiusure → namespace globale;
//!   assegnazione: primo namespace che contiene già il simbolo, altrimenti
//!   definizione nel namespace locale.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use crate::ast::FuncDef;
use crate::num;

pub type Str = Rc<str>;

/// Chiave di hash: in Nasal `h[1]` e `h["1"]` sono la **stessa** chiave
/// (`naEqual` confronta numericamente dopo la conversione).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Key {
    /// Valore numerico codificato come bit (per l'uguaglianza esatta).
    Num(u64),
    Str(Str),
}

impl Key {
    pub fn from_value(v: &Value) -> Option<Key> {
        match v {
            Value::Num(n) => Some(Key::Num(n.to_bits())),
            Value::Str(s) => Some(match num::tonum(s) {
                Some(n) => Key::Num(n.to_bits()),
                None => Key::Str(s.clone()),
            }),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Key::Num(bits) => Value::Num(f64::from_bits(*bits)),
            Key::Str(s) => Value::Str(s.clone()),
        }
    }
}

/// Hash Nasal: mappa chiave→valore **con ordine di inserimento**.
///
/// In FG l'ordine di `keys()` è quello della tabella hash in C (dipendente
/// dagli indirizzi), quindi non è un contratto: qui è deterministico per avere
/// test riproducibili.
#[derive(Default, Debug)]
pub struct Hash {
    order: Vec<Key>,
    map: HashMap<Key, Value>,
}

impl Hash {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn get(&self, k: &Key) -> Option<&Value> {
        self.map.get(k)
    }

    pub fn set(&mut self, k: Key, v: Value) {
        if let std::collections::hash_map::Entry::Vacant(e) = self.map.entry(k.clone()) {
            self.order.push(k);
            e.insert(v);
        } else {
            self.map.insert(k, v);
        }
    }

    pub fn remove(&mut self, k: &Key) -> bool {
        if self.map.remove(k).is_some() {
            self.order.retain(|x| x != k);
            true
        } else {
            false
        }
    }

    pub fn keys(&self) -> impl Iterator<Item = &Key> {
        self.order.iter()
    }

    pub fn values(&self) -> impl Iterator<Item = &Value> {
        self.order.iter().filter_map(|k| self.map.get(k))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Key, &Value)> {
        self.order
            .iter()
            .filter_map(move |k| self.map.get(k).map(|v| (k, v)))
    }
}

/// Funzione definita in Nasal (chiusura).
#[derive(Debug)]
pub struct Func {
    pub def: Rc<FuncDef>,
    pub env: Env,
}

/// Namespace: variabili di una chiamata + catena delle chiusure.
#[derive(Debug)]
pub struct Frame {
    pub vars: RefCell<HashMap<Str, Value>>,
    pub parent: Option<Env>,
}

pub type Env = Rc<Frame>;

impl Frame {
    /// Namespace globale (radice della catena).
    pub fn global() -> Env {
        Rc::new(Frame {
            vars: RefCell::new(HashMap::new()),
            parent: None,
        })
    }

    /// Nuovo namespace locale figlio di `parent` (una chiamata).
    pub fn child(parent: &Env) -> Env {
        Rc::new(Frame {
            vars: RefCell::new(HashMap::new()),
            parent: Some(parent.clone()),
        })
    }

    pub fn get(&self, name: &str) -> Option<Value> {
        let mut cur = Some(self);
        while let Some(f) = cur {
            if let Some(v) = f.vars.borrow().get(name) {
                return Some(v.clone());
            }
            cur = f.parent.as_deref();
        }
        None
    }

    /// Assegna come `setSymbol`: primo namespace che possiede il simbolo,
    /// altrimenti definizione in `self`.
    pub fn set(&self, name: Str, value: Value) {
        let mut cur = Some(self);
        while let Some(f) = cur {
            if let Some(slot) = f.vars.borrow_mut().get_mut(&name) {
                *slot = value;
                return;
            }
            cur = f.parent.as_deref();
        }
        self.vars.borrow_mut().insert(name, value);
    }

    /// `OP_SETLOCAL`: definisce sempre in questo namespace (`var x = …`).
    pub fn set_local(&self, name: Str, value: Value) {
        self.vars.borrow_mut().insert(name, value);
    }

    pub fn define(&self, name: &str, value: Value) {
        self.vars.borrow_mut().insert(Rc::from(name), value);
    }
}

/// Riferimento a un oggetto gestito da Rust (nodo di proprietà, timer, …).
///
/// `id` è un handle opaco per l'host: l'interprete non sa cosa sia, lo passa
/// al [`crate::interp::Host`] quando serve un membro o una chiamata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GhostId {
    pub tag: &'static str,
    pub id: u64,
}

/// Valore Nasal.
#[derive(Clone, Debug)]
pub enum Value {
    Nil,
    Num(f64),
    Str(Str),
    Vec(Rc<RefCell<Vec<Value>>>),
    Hash(Rc<RefCell<Hash>>),
    Func(Rc<Func>),
    /// Funzione nativa (`size`, `setprop`, …): nome nella tabella builtin.
    Builtin(&'static str),
    /// Oggetto opaco gestito da Rust (nodi proprietà, timer, …).
    Ghost(GhostId),
}

impl Value {
    pub fn num(n: f64) -> Value {
        Value::Num(n)
    }

    pub fn bool(b: bool) -> Value {
        Value::Num(if b { 1.0 } else { 0.0 })
    }

    pub fn str(s: &str) -> Value {
        Value::Str(Rc::from(s))
    }

    pub fn vec(v: Vec<Value>) -> Value {
        Value::Vec(Rc::new(RefCell::new(v)))
    }

    pub fn hash(h: Hash) -> Value {
        Value::Hash(Rc::new(RefCell::new(h)))
    }

    pub fn new_vec() -> Value {
        Value::vec(Vec::new())
    }

    pub fn new_hash() -> Value {
        Value::hash(Hash::new())
    }

    pub fn ghost(tag: &'static str, id: u64) -> Value {
        Value::Ghost(GhostId { tag, id })
    }

    pub fn ghost_id(&self) -> Option<GhostId> {
        match self {
            Value::Ghost(g) => Some(*g),
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Nil => "nil",
            Value::Num(_) => "scalar",
            Value::Str(_) => "scalar",
            Value::Vec(_) => "vector",
            Value::Hash(_) => "hash",
            Value::Func(_) | Value::Builtin(_) => "func",
            Value::Ghost(_) => "ghost",
        }
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    pub fn is_num(&self) -> bool {
        matches!(self, Value::Num(_))
    }

    pub fn as_num(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// `naNumValue`: numero, oppure stringa convertibile, altrimenti `None`.
    pub fn to_num_value(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            Value::Str(s) => num::tonum(s),
            _ => None,
        }
    }

    /// `naStringValue`: stringa, numero formattato, oppure `nil`.
    pub fn to_str_value(&self) -> Option<Value> {
        match self {
            Value::Str(_) => Some(self.clone()),
            Value::Num(n) => Some(Value::str(&num::fromnum(*n))),
            _ => None,
        }
    }

    /// `boolify` (code.c): vuoto/nil/0/"" falso; il resto vero.
    pub fn truthy(&self) -> Option<bool> {
        match self {
            Value::Num(n) => Some(*n != 0.0),
            Value::Nil => Some(false),
            Value::Vec(v) => Some(!v.borrow().is_empty()),
            Value::Hash(h) => Some(!h.borrow().is_empty()),
            Value::Str(s) => {
                if s.is_empty() {
                    Some(false)
                } else {
                    Some(num::tonum(s).map(|n| n != 0.0).unwrap_or(true))
                }
            }
            Value::Func(_) | Value::Builtin(_) | Value::Ghost(_) => Some(true),
        }
    }

    /// `naIsScalar` (per le chiavi di hash / indici).
    pub fn is_scalar(&self) -> bool {
        matches!(self, Value::Num(_) | Value::Str(_))
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Nil => write!(f, "nil"),
            Value::Num(n) => write!(f, "{}", num::fromnum(*n)),
            Value::Str(s) => write!(f, "{s}"),
            Value::Vec(v) => {
                write!(f, "[")?;
                for (i, x) in v.borrow().iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{x}")?;
                }
                write!(f, "]")
            }
            Value::Hash(_) => write!(f, "<hash>"),
            Value::Func(_) | Value::Builtin(_) => write!(f, "<func>"),
            Value::Ghost(g) => write!(f, "<{}:{}>", g.tag, g.id),
        }
    }
}

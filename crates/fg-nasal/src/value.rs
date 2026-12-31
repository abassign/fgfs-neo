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
    /// A hash key from a value.
    ///
    /// A **number** is a number key, so `h[1]` and `h["1"]` are the same entry
    /// (Nasal's C implementation converts the number with `num2str`). A string
    /// is a number key **only when it is that same canonical text**: `"08"` is
    /// the string key `08`, not the number 8 — a runway number (`08`), an ICAO
    /// code or a callsign with leading zeros is a *name*, and merging it with
    /// the number made `airports["LOWI"].runways["08"]` nil (C169).
    pub fn from_value(v: &Value) -> Option<Key> {
        match v {
            Value::Num(n) => Some(Key::Num(n.to_bits())),
            Value::Str(s) => Some(Key::Str(s.clone()).canonical()),
            _ => None,
        }
    }

    /// La stessa chiave nella forma **canonica**: un testo che è esattamente la
    /// scrittura di un numero (`"26"`, `"1"`, `"-3"`) è la chiave numerica.
    ///
    /// Serve a tenere **simmetrico** l'accesso: `from_value` normalizza i valori
    /// (`h[1]` e `h["1"]` sono la stessa voce), quindi anche la scrittura deve
    /// passare di qui — altrimenti un hash costruito dal codice con
    /// `Key::Str("26")` non si ritrovava più con `h["26"]` (le piste di un
    /// aeroporto, `airports["LOWI"].runways["26"]`, C169). Un testo con zeri
    /// iniziali (`"08"`) **non** è canonico: resta il nome `08`.
    pub fn canonical(self) -> Key {
        match self {
            Key::Str(s) => match num::tonum(&s) {
                Some(n) if num::fromnum(n) == *s => Key::Num(n.to_bits()),
                _ => Key::Str(s),
            },
            k => k,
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
///
/// Due supporti (ADR 0006):
///
/// * `Map` — un hash normale;
/// * `Frame` — una **vista** sul namespace di una funzione, perché in FG
///   `frame->locals` *è* un hash (`lib.c`, `f_caller`) e `fgdata/Nasal/io.nas`
///   lo usa (`contains(caller()[0], module)`) per non ricaricare un modulo.
///   La vista legge i **locali** (slot risolti al parse) e i `vars` del frame:
///   è una proiezione dello storage, non una copia, quindi non possono
///   divergere. Scrivere nella vista scrive nel frame, come in FG.
#[derive(Debug)]
enum HashStore {
    Map {
        order: Vec<Key>,
        map: HashMap<Key, Value>,
    },
    Frame(Env),
}

#[derive(Debug)]
pub struct Hash {
    inner: HashStore,
}

impl Default for Hash {
    fn default() -> Self {
        Hash {
            inner: HashStore::Map {
                order: Vec::new(),
                map: HashMap::new(),
            },
        }
    }
}

impl Hash {
    pub fn new() -> Self {
        Self::default()
    }

    /// Vista hash sul namespace di un frame (ADR 0006).
    pub fn over_frame(env: &Env) -> Self {
        Hash {
            inner: HashStore::Frame(env.clone()),
        }
    }

    /// Il frame dietro una vista: serve a `bind`/`call` con namespace, cioè a
    /// `func->namespace = hash` e `naCall(…, callns)` di `lib.c`. `None` per un
    /// hash normale.
    pub fn frame_env(&self) -> Option<Env> {
        match &self.inner {
            HashStore::Frame(env) => Some(env.clone()),
            HashStore::Map { .. } => None,
        }
    }

    pub fn is_frame_view(&self) -> bool {
        matches!(self.inner, HashStore::Frame(_))
    }

    pub fn len(&self) -> usize {
        match &self.inner {
            HashStore::Map { map, .. } => map.len(),
            HashStore::Frame(env) => env.names().len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, k: &Key) -> Option<Value> {
        let k = &k.clone().canonical();
        match &self.inner {
            HashStore::Map { map, .. } => map.get(k).cloned(),
            HashStore::Frame(env) => match k {
                Key::Str(name) => env.lookup_local(name),
                // un namespace di funzione non ha chiavi numeriche
                Key::Num(_) => None,
            },
        }
    }

    pub fn set(&mut self, k: Key, v: Value) {
        let k = k.canonical();
        match &mut self.inner {
            HashStore::Map { order, map } => {
                if let std::collections::hash_map::Entry::Vacant(e) = map.entry(k.clone()) {
                    order.push(k);
                    e.insert(v);
                } else {
                    map.insert(k, v);
                }
            }
            HashStore::Frame(env) => {
                if let Key::Str(name) = k {
                    env.assign_local(name, v);
                }
            }
        }
    }

    pub fn remove(&mut self, k: &Key) -> bool {
        let k = &k.clone().canonical();
        match &mut self.inner {
            HashStore::Map { order, map } => {
                if map.remove(k).is_some() {
                    order.retain(|x| x != k);
                    true
                } else {
                    false
                }
            }
            HashStore::Frame(env) => match k {
                Key::Str(name) => env.remove_local(name),
                Key::Num(_) => false,
            },
        }
    }

    /// Coppie in ordine di inserimento. **Per valore**: una vista su un frame
    /// non può prestare riferimenti dentro i `RefCell` (ADR 0006).
    pub fn pairs(&self) -> Vec<(Key, Value)> {
        match &self.inner {
            HashStore::Map { order, map } => order
                .iter()
                .filter_map(|k| map.get(k).map(|v| (k.clone(), v.clone())))
                .collect(),
            HashStore::Frame(env) => env.names(),
        }
    }

    pub fn keys(&self) -> Vec<Key> {
        self.pairs().into_iter().map(|(k, _)| k).collect()
    }

    pub fn values(&self) -> Vec<Value> {
        self.pairs().into_iter().map(|(_, v)| v).collect()
    }

    pub fn iter(&self) -> Vec<(Key, Value)> {
        self.pairs()
    }
}

/// Funzione definita in Nasal (chiusura).
#[derive(Debug)]
pub struct Func {
    pub def: Rc<FuncDef>,
    pub env: Env,
}

/// Variabili di un namespace: **vettore finché è piccolo, mappa quando cresce**.
///
/// Misurato (2026-11-20, `scripts/nasal-bench.sh` e le sonde in `test/nasal-bench/`):
///
/// * un frame di **chiamata** ha due-cinque nomi (parametri + `var`): un vettore
///   con scansione lineare costa meno di hashare il nome e non alloca;
/// * un frame di **chunk** può averne migliaia (`Nasal/*.nas` definisce le
///   costanti di FG, un aereo le sue): con la scansione lineare un ciclo su un
///   globale costava **668 ms** dove il C ne mette 49 (13,6×);
/// * ma con **tre** nomi la mappa è più lenta del vettore (168 vs 119 ms per un
///   milione di iterazioni).
///
/// Quindi: si parte dal vettore e si promuove a mappa oltre [`PROMOTE_AT`] nomi.
/// Il confronto dei nomi parte da `Rc::ptr_eq`, perché il lexer interna gli
/// identificatori di un sorgente (una sola allocazione per nome distinto).
const PROMOTE_AT: usize = 64;

#[derive(Debug)]
enum Inner {
    Inline(Vec<(Str, Value)>),
    Map(HashMap<Str, Value>),
}

#[derive(Debug)]
pub struct Vars {
    inner: RefCell<Inner>,
}

impl Vars {
    pub fn inline() -> Self {
        Vars {
            inner: RefCell::new(Inner::Inline(Vec::new())),
        }
    }

    pub fn map() -> Self {
        Vars {
            inner: RefCell::new(Inner::Map(HashMap::new())),
        }
    }

    pub fn get(&self, name: &str) -> Option<Value> {
        match &*self.inner.borrow() {
            Inner::Inline(v) => v.iter().find(|(k, _)| &**k == name).map(|(_, x)| x.clone()),
            Inner::Map(m) => m.get(name).cloned(),
        }
    }

    pub fn has(&self, name: &Str) -> bool {
        match &*self.inner.borrow() {
            Inner::Inline(v) => v.iter().any(|(k, _)| same(k, name)),
            Inner::Map(m) => m.contains_key(name),
        }
    }

    /// Aggiorna il primo che possiede il nome; `false` se non c'è.
    pub fn update(&self, name: &Str, value: Value) -> bool {
        match &mut *self.inner.borrow_mut() {
            Inner::Inline(v) => match v.iter_mut().find(|(k, _)| same(k, name)) {
                Some(slot) => {
                    slot.1 = value;
                    true
                }
                None => false,
            },
            Inner::Map(m) => match m.get_mut(name) {
                Some(slot) => {
                    *slot = value;
                    true
                }
                None => false,
            },
        }
    }

    /// Inserisce o sostituisce **in questo** namespace, promuovendo se cresce.
    pub fn insert(&self, name: Str, value: Value) {
        let mut inner = self.inner.borrow_mut();
        let promote = match &*inner {
            Inner::Inline(v) => v.len() >= PROMOTE_AT && !v.iter().any(|(k, _)| same(k, &name)),
            Inner::Map(_) => false,
        };
        if promote {
            let Inner::Inline(v) = std::mem::replace(&mut *inner, Inner::Map(HashMap::new()))
            else {
                unreachable!()
            };
            let mut m: HashMap<Str, Value> = v.into_iter().collect();
            m.insert(name, value);
            *inner = Inner::Map(m);
            return;
        }
        match &mut *inner {
            Inner::Inline(v) => match v.iter_mut().find(|(k, _)| same(k, &name)) {
                Some(slot) => slot.1 = value,
                None => v.push((name, value)),
            },
            Inner::Map(m) => {
                m.insert(name, value);
            }
        }
    }

    pub fn len(&self) -> usize {
        match &*self.inner.borrow() {
            Inner::Inline(v) => v.len(),
            Inner::Map(m) => m.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Rimozione di un nome (la vista hash di un frame la espone).
    pub fn remove(&self, name: &str) -> bool {
        match &mut *self.inner.borrow_mut() {
            Inner::Inline(v) => match v.iter().position(|(k, _)| &**k == name) {
                Some(i) => {
                    v.remove(i);
                    true
                }
                None => false,
            },
            Inner::Map(m) => m.remove(&Str::from(name)).is_some(),
        }
    }

    /// Iterazione (namespace degli argomenti con nome), in ordine di inserimento
    /// per la forma `Inline`.
    pub fn for_each(&self, mut f: impl FnMut(&Str, &Value)) {
        match &*self.inner.borrow() {
            Inner::Inline(v) => {
                for (k, x) in v.iter() {
                    f(k, x);
                }
            }
            Inner::Map(m) => {
                for (k, x) in m.iter() {
                    f(k, x);
                }
            }
        }
    }
}

/// Namespace: variabili di una chiamata + catena delle chiusure.
#[derive(Debug)]
pub struct Frame {
    pub vars: Vars,
    /// **Slot dei locali** della funzione in corso: indici risolti al parse
    /// (`Expr::Local`), quindi una lettura è un accesso a vettore senza
    /// confronto di nomi — l'`OP_LOCAL` del C.
    pub slots: RefCell<Vec<Value>>,
    /// Nomi degli slot, in ordine: serve al percorso **dinamico** (una chiusura
    /// che legge il locale della funzione esterna, o un `var` in un ciclo) per
    /// trovare lo slot partendo dal nome.
    pub locals: Rc<Vec<Str>>,
    pub parent: Option<Env>,
}

pub type Env = Rc<Frame>;

/// Due nomi sono lo stesso simbolo? Prima il puntatore, poi i byte.
#[inline]
fn same(a: &Str, b: &Str) -> bool {
    Rc::ptr_eq(a, b) || a == b
}

impl Frame {
    /// Frame di una **chiamata**: la tabella dei locali della funzione e gli
    /// slot già dimensionati (`nil`).
    pub fn func_frame(parent: &Env, locals: Rc<Vec<Str>>, slots: usize) -> Env {
        Rc::new(Frame {
            vars: Vars::inline(),
            slots: RefCell::new(vec![Value::Nil; slots]),
            locals,
            parent: Some(parent.clone()),
        })
    }

    /// Slot di un locale del **frame corrente** (risolto al parse).
    #[inline]
    pub fn slot(&self, i: u16) -> Value {
        self.slots
            .borrow()
            .get(i as usize)
            .cloned()
            .unwrap_or(Value::Nil)
    }

    #[inline]
    pub fn set_slot(&self, i: u16, value: Value) {
        let mut s = self.slots.borrow_mut();
        if let Some(slot) = s.get_mut(i as usize) {
            *slot = value;
        } else {
            s.resize(i as usize + 1, Value::Nil);
            s[i as usize] = value;
        }
    }

    /// Indice dello slot se il nome è un locale **di questo** frame.
    #[inline]
    fn local_slot(&self, name: &str) -> Option<u16> {
        self.locals
            .iter()
            .position(|n| &**n == name)
            .map(|i| i as u16)
    }

    /// Namespace globale (radice della catena).
    pub fn global() -> Env {
        Rc::new(Frame {
            vars: Vars::inline(),
            slots: RefCell::new(Vec::new()),
            locals: Rc::new(Vec::new()),
            parent: None,
        })
    }

    /// Nuovo namespace locale figlio di `parent` (una **chiamata**). Pochi nomi
    /// (parametri + `var`), quindi vettore con scansione lineare.
    pub fn child(parent: &Env) -> Env {
        Rc::new(Frame {
            vars: Vars::inline(),
            slots: RefCell::new(Vec::new()),
            locals: Rc::new(Vec::new()),
            parent: Some(parent.clone()),
        })
    }

    /// Namespace di un **chunk** (uno script, un modulo): stesso vettore, con la
    /// promozione a mappa se i `var` di primo livello si contano a centinaia.
    pub fn chunk(parent: &Env) -> Env {
        Rc::new(Frame {
            vars: Vars::inline(),
            slots: RefCell::new(Vec::new()),
            locals: Rc::new(Vec::new()),
            parent: Some(parent.clone()),
        })
    }

    /// Valore di un nome **in questo frame** (locali/slot prima, poi `vars`).
    /// È la lettura che usa la vista hash (ADR 0006).
    pub fn lookup_local(&self, name: &str) -> Option<Value> {
        if let Some(i) = self.local_slot(name) {
            return Some(self.slot(i));
        }
        self.vars.get(name)
    }

    /// Scrittura nella vista hash: se il nome è un locale va nello slot.
    pub fn assign_local(&self, name: Str, value: Value) {
        self.set_local(name, value);
    }

    /// Rimozione di un nome da questo frame (la vista hash la espone).
    pub fn remove_local(&self, name: &str) -> bool {
        if let Some(i) = self.local_slot(name) {
            self.set_slot(i, Value::Nil);
            return true;
        }
        self.vars.remove(name)
    }

    /// Tutte le coppie nome→valore **di questo frame**, in ordine: prima i
    /// locali (ordine di slot), poi i `vars`. È ciò che la vista hash espone:
    /// in FG `frame->locals` contiene esattamente questo.
    pub fn names(&self) -> Vec<(crate::value::Key, Value)> {
        let mut out: Vec<(crate::value::Key, Value)> = {
            let slots = self.slots.borrow();
            self.locals
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    (
                        crate::value::Key::Str(n.clone()),
                        slots.get(i).cloned().unwrap_or(Value::Nil),
                    )
                })
                .collect()
        };
        self.vars
            .for_each(|k, v| out.push((crate::value::Key::Str(k.clone()), v.clone())));
        out
    }

    pub fn get(&self, name: &str) -> Option<Value> {
        // Nel **frame corrente** i locali non si cercano per nome: quelli sono
        // letti staticamente (`Expr::Local`, risolto dal parse). Un nome che
        // arriva qui e non è nei `vars` (me/arg/argomenti con nome) è
        // "undefined symbol" se il suo `var` viene dopo, come in FG.
        if let Some(v) = self.vars.get(name) {
            return Some(v);
        }
        // Risalendo la catena (una chiusura che legge i locali esterni) i
        // locali del frame esterno si trovano per nome.
        let mut cur = self.parent.as_deref();
        while let Some(f) = cur {
            if let Some(i) = f.local_slot(name) {
                return Some(f.slot(i));
            }
            if let Some(v) = f.vars.get(name) {
                return Some(v);
            }
            cur = f.parent.as_deref();
        }
        None
    }

    /// Il simbolo è **già** in questo namespace (parametri obbligatori mancanti)?
    #[inline]
    pub fn has(&self, name: &Str) -> bool {
        self.local_slot(name).is_some() || self.vars.has(name)
    }

    /// Assegna come `setSymbol`: primo namespace che possiede il simbolo,
    /// altrimenti definizione in `self`.
    pub fn set(&self, name: Str, value: Value) {
        // Simmetrico a `get`: il frame corrente aggiorna solo i `vars`; i
        // locali si scrivono staticamente (`LValue::Slot`) o, risalendo, nel
        // frame esterno che li possiede.
        if self.vars.update(&name, value.clone()) {
            return;
        }
        let mut cur = self.parent.as_deref();
        while let Some(f) = cur {
            if let Some(i) = f.local_slot(&name) {
                f.set_slot(i, value);
                return;
            }
            if f.vars.update(&name, value.clone()) {
                return;
            }
            cur = f.parent.as_deref();
        }
        self.vars.insert(name, value);
    }

    /// `OP_SETLOCAL`: definisce in **questo** namespace (`var x = …`). Se il
    /// nome è un locale della funzione, va nel suo slot.
    pub fn set_local(&self, name: Str, value: Value) {
        match self.local_slot(&name) {
            Some(i) => self.set_slot(i, value),
            None => self.vars.insert(name, value),
        }
    }

    pub fn define(&self, name: &str, value: Value) {
        self.set_local(Rc::from(name), value);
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

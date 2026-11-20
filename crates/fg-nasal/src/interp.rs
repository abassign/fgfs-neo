//! Valutatore Nasal.
//!
//! Semantica ripresa da `simgear/nasal/code.c`:
//! - `and`/`or` corto-circuitano e restituiscono l'**operando** (non un bool);
//! - `truthy` = `boolify` (nil/0/""/vettore vuoto/hash vuoto sono falsi);
//! - contesti numerici e di stringa falliscono con i messaggi di FG;
//! - `~` concatena stringhe o **vettori**; `==` confronta numericamente anche
//!   `1` con `"1"`; vettori/hash/funzioni si confrontano per identità;
//! - le funzioni catturano il namespace del frame di creazione (chiusure per
//!   riferimento), non per copia.

use std::cell::RefCell;
use std::rc::Rc;

use crate::ast::*;
use crate::builtins;
use crate::num;
use crate::value::{Env, Frame, Func, GhostId, Hash, Key, Str, Value};

/// Errore di esecuzione (sorgente + riga, come il messaggio di FG).
#[derive(Debug, Clone)]
pub struct Error {
    pub msg: String,
    pub src: Rc<str>,
    pub line: u32,
    pub stack: Vec<(Rc<str>, u32)>,
}

impl Error {
    pub fn render(&self) -> String {
        let mut out = format!(
            "Runtime error: {}\n  at {}, line {}",
            self.msg, self.src, self.line
        );
        for (s, l) in &self.stack {
            out.push_str(&format!("\n  called from: {s}, line {l}"));
        }
        out
    }
}

/// Errore o interruzione di controllo (`return` usato come espressione).
#[derive(Debug, Clone)]
pub enum EvalErr {
    /// L'errore è **in scatola**: `EvalErr` inline era 72 byte (String +
    /// `Rc<str>` + `Vec`), e questo tipo è il valore di ritorno di **ogni**
    /// `eval`: 40 byte di traffico in meno per nodo. Costruire l'errore è
    /// freddo, quindi l'allocazione non conta.
    Error(Box<Error>),
    Return(Value),
}

impl EvalErr {
    /// Messaggio pronto per la stampa (come `checkError` di nasal-bin).
    pub fn render(&self) -> String {
        match self {
            EvalErr::Error(e) => e.render(),
            EvalErr::Return(v) => format!("<return {v:?}>"),
        }
    }
}

impl From<Error> for EvalErr {
    fn from(e: Error) -> Self {
        EvalErr::Error(Box::new(e))
    }
}

pub type Result<T> = std::result::Result<T, EvalErr>;

/// Una voce della pila delle chiamate.
///
/// `env` è il namespace del **chiamante**: `lib.c` (`f_caller`) restituisce
/// proprio quello come hash, e `fgdata/Nasal/io.nas` lo usa per non ricaricare
/// un modulo (`contains(caller()[0], module)`). `func` è la funzione chiamata,
/// `src`/`line` il punto di chiamata (per gli errori).
pub struct CallFrame {
    pub env: Env,
    pub func: Value,
    pub src: Rc<str>,
    pub line: u32,
}

/// Esito di un'istruzione. Il valore trasportato è quello dell'ultima
/// espressione: in Nasal una funzione **restituisce l'ultimo valore**
/// valutato nel corpo (`func() { var y = 2; }()` vale 2).
enum Flow {
    Normal(Value),
    /// `break;` (`None`) o `break ETICHETTA;`
    Break(Option<Str>),
    /// `continue;` (`None`) o `continue ETICHETTA;`
    Continue(Option<Str>),
}

/// Funzioni e oggetti forniti dall'applicazione (proprietà FG, timer, io…).
///
/// L'interprete resta indipendente da FlightGear: quando un nome non è nella
/// libreria standard lo chiede all'host, e i membri degli oggetti opachi
/// (`props.Node`, timer, …) passano da qui.
pub trait Host {
    /// Chiama una funzione dell'host (`setprop`, `io.include`, …).
    fn call(
        &mut self,
        name: &str,
        me: &Value,
        args: &[Value],
    ) -> std::result::Result<Value, String>;

    /// Membro di un oggetto opaco (`node.getValue`, `timer.start`, …).
    fn member(&mut self, ghost: GhostId, name: &str) -> Option<Value>;

    /// Scrittura di un membro (`timer.singleShot = 1`). `false` = rifiutata.
    fn set_member(&mut self, _ghost: GhostId, _name: &str, _value: &Value) -> bool {
        false
    }

    /// Fa avanzare il tempo di `dt` secondi e accoda le callback Nasal da
    /// eseguire (listener dei cambi, timer scaduti). L'host **non** chiama
    /// l'interprete: evita la rientranza, i callback li esegue `Interp::pump`.
    fn tick(&mut self, _dt: f64) -> std::result::Result<usize, String> {
        Ok(0)
    }

    /// Callback che FG esegue **dentro** la chiamata dell'host: oggi solo la
    /// chiamata iniziale di `setlistener` (`init != 0`). L'host non rientra
    /// nell'interprete; le accoda qui e l'interprete le esegue appena la
    /// chiamata all'host ritorna, cioè prima dell'istruzione successiva —
    /// che è esattamente la semantica di FG (`view.nas` ci conta: `m.reset()`
    /// legge quello che la callback iniziale ha appena creato).
    fn take_immediate_calls(&mut self) -> Vec<(Value, Value, Vec<Value>)> {
        Vec::new()
    }

    /// Script da eseguire subito (`io.include`): `(nome, sorgente)`.
    fn take_scripts(&mut self) -> Vec<(String, String)> {
        Vec::new()
    }

    /// Callback in attesa: `(funzione, me, argomenti)`.
    fn take_callbacks(&mut self) -> Vec<(Value, Value, Vec<Value>)> {
        Vec::new()
    }

    /// Permette all'app di riprendersi l'host concreto da un `Box<dyn Host>`.
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any>;
}

/// Interprete: namespace globale, uscita di `print`, stato della chiamata.
pub struct Interp {
    pub globals: Env,
    /// Buffer di `print()`/`stdout` dei modelli (`print` scrive qui).
    pub out: String,
    /// Sorgente in esecuzione (per gli errori).
    pub src: Rc<str>,
    line: u32,
    depth: usize,
    rng_state: u64,
    /// Tetto di ricorsione (in FG `MAX_RECURSION` = 128).
    pub max_depth: usize,
    /// Errori delle callback (listener/timer) dell'ultimo `pump`: **non**
    /// interrompono le altre callback, come in FG, che si limita a loggare.
    callback_errors: Vec<String>,
    /// Proprietà/timer registrati dai moduli FG (usato dai binding).
    pub host: HostState,
    /// Binding dell'applicazione (assente = interprete "puro").
    app: Option<Box<dyn Host>>,
    /// Errori degli script inclusi (`io.include`): li riporta l'app.
    pub include_errors: Vec<String>,
    /// Pila delle chiamate: `(sorgente, riga del punto di chiamata)`, usata da
    /// `caller()` come in `lib.c`.
    frames: Vec<CallFrame>,
    /// Anello delle ultime istruzioni eseguite (`(sorgente, riga)`), **spento di
    /// default**: si accende con [`Interp::trace_on`] e serve a dire *dove* si è
    /// fermato uno script quando la sola riga dell'errore non basta. Qui non si
    /// logga niente (questo crate non dipende da `log`): il buffer lo legge chi
    /// ha i log, cioè l'host.
    trace: Option<Vec<(Rc<str>, u32)>>,
}

/// Stato che i binding FG (proprietà, timer) possono usare.
#[derive(Default)]
pub struct HostState {
    /// Proprietà impostate da `setprop` quando non c'è un albero vero dietro.
    pub props: std::collections::HashMap<String, Value>,
    /// Timer armati con `settimer`: (id, secondi, funzione).
    pub timers: Vec<(u64, f64, Value)>,
    pub next_timer: u64,
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

impl Interp {
    pub fn new() -> Self {
        let globals = Frame::global();
        let mut it = Interp {
            globals,
            out: String::new(),
            src: Rc::from("<stdin>"),
            line: 1,
            depth: 0,
            rng_state: 0x2545_f491_4f6c_dd1d,
            max_depth: 128,
            callback_errors: Vec::new(),
            host: HostState::default(),
            app: None,
            include_errors: Vec::new(),
            frames: Vec::new(),
            trace: None,
        };
        builtins::install(&mut it);
        it
    }

    /// Installa i binding dell'applicazione.
    pub fn set_host(&mut self, host: Box<dyn Host>) {
        self.app = Some(host);
    }

    /// Estrae i binding dell'app (per lavorarci fuori dall'interprete).
    pub fn take_host(&mut self) -> Option<Box<dyn Host>> {
        self.app.take()
    }

    /// Reinstalla i binding dell'app.
    pub fn put_host(&mut self, host: Box<dyn Host>) {
        self.app = Some(host);
    }

    /// Avanza il tempo dell'app e esegue listener/timer accodati.
    ///
    /// I callback girano **fuori** dal `tick` (l'host non rientra
    /// nell'interprete): se un callback cambia proprietà, i nuovi listener
    /// vengono accodati e girano al giro successivo, con un tetto di giri per
    /// non entrare in loop.
    pub fn pump(&mut self, dt: f64) -> Result<usize> {
        if self.app.is_none() {
            return Ok(0);
        }
        let queued = match self.app.as_mut() {
            Some(h) => h.tick(dt),
            None => Ok(0),
        };
        queued.map_err(|msg| EvalErr::Error(Box::new(self.make_err(msg))))?;
        let mut fired = 0;
        for _ in 0..16 {
            let cbs = match self.app.as_mut() {
                Some(h) => h.take_callbacks(),
                None => Vec::new(),
            };
            if cbs.is_empty() {
                break;
            }
            for (f, me, args) in cbs {
                if let Err(e) = self.call(&f, me, args) {
                    // Who failed? A listener/timer error used to arrive with the
                    // label of whatever script ran last, which is useless.
                    let origin = match &f {
                        Value::Func(func) => format!("{}:{}", func.def.src, func.def.line),
                        other => other.type_name().to_string(),
                    };
                    // Il testo è **completo** (`render()` include la catena
                    // "called from: …"): l'host ne logga la prima riga come
                    // avviso e le altre a `debug`. `fg-nasal` non dipende da
                    // `log` (crate senza dipendenze): la decisione di come
                    // mostrarlo non è sua.
                    let text = match e {
                        EvalErr::Error(err) => format!("{origin}: {}", err.render()),
                        other => format!("{origin}: {other:?}"),
                    };
                    // **One broken listener must not cancel the others**: in FG
                    // the event manager logs and goes on. Aircraft scripts do rely
                    // on it — the G91 engine start stopped because the TACAN gauge
                    // raised on a missing node (C141).
                    self.callback_errors.push(text);
                    continue;
                }
                fired += 1;
            }
        }
        Ok(fired)
    }

    /// Errori delle callback raccolti dall'ultimo `pump` (da svuotare).
    pub fn take_callback_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.callback_errors)
    }

    /// Chiama una funzione dell'host (usata dai builtin sconosciuti).
    pub fn call_app(&mut self, name: &str, me: &Value, args: &[Value]) -> Result<Value> {
        let Some(host) = self.app.as_mut() else {
            return self.err(format!("undefined symbol: {name}"));
        };
        let r = host.call(name, me, args);
        // Le chiamate "immediate" dell'host (l'`initial` di `setlistener`)
        // girano **qui**, prima di tornare al chiamante Nasal.
        let immediate = host.take_immediate_calls();
        for (f, me, args) in immediate {
            self.call(&f, me, args)?;
        }
        // `io.include` chiede di eseguire un file *subito*, come in FG: gli
        // script accodati dall'host girano prima di tornare al chiamante.
        let scripts = match self.app.as_mut() {
            Some(h) => h.take_scripts(),
            None => Vec::new(),
        };
        let saved_src = self.src.clone();
        for (name, src) in scripts {
            if let Err(e) = self.run_source(&src, &name, Vec::new()) {
                self.include_errors.push(e.render());
            }
        }
        self.src = saved_src;
        match r {
            Ok(v) => Ok(v),
            Err(msg) => self.err(msg),
        }
    }

    /// Membro di un oggetto opaco.
    fn app_member(&mut self, ghost: GhostId, name: &str) -> Option<Value> {
        self.app.as_mut()?.member(ghost, name)
    }

    /// Scrittura di un membro di un oggetto opaco.
    fn app_set_member(&mut self, ghost: GhostId, name: &str, value: &Value) -> bool {
        match self.app.as_mut() {
            Some(h) => h.set_member(ghost, name, value),
            None => false,
        }
    }

    pub fn err<T>(&self, msg: impl Into<String>) -> Result<T> {
        Err(EvalErr::Error(Box::new(self.make_err(msg))))
    }

    fn next_rand(&mut self) -> f64 {
        // xorshift64*: deterministico, sostituibile con un PRNG di FG
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        ((x.wrapping_mul(0x2545_f491_4f6c_dd1d)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Esegue un programma parsato in un namespace figlio del globale
    /// (come `naBindFunction(code, namespace)` + `naCall` in nasal-bin).
    pub fn run(&mut self, stmts: &[Stmt], args: Vec<Value>) -> Result<Value> {
        let env = Frame::chunk(&self.globals.clone());
        self.run_in_env(stmts, &env, args)
    }

    /// Esegue un programma in un namespace già pronto (usato dai moduli).
    pub fn run_in_env(&mut self, stmts: &[Stmt], env: &Env, args: Vec<Value>) -> Result<Value> {
        env.define("arg", Value::vec(args));
        match self.exec_block(stmts, env) {
            Ok(Flow::Normal(v)) => Ok(v),
            Ok(Flow::Break(_) | Flow::Continue(_)) => self.err("break/continue fuori da un ciclo"),
            // `return` al livello dello script: è il valore del programma
            Err(EvalErr::Return(v)) => Ok(v),
            Err(EvalErr::Error(e)) => Err(EvalErr::Error(e)),
        }
    }

    /// Esegue uno script **nello scope globale** (`var D2R = …` diventa un
    /// globale, come i file di costanti di FG).
    pub fn run_global(&mut self, src: &str, name: &str) -> Result<Value> {
        self.src = Rc::from(name);
        let stmts = crate::parser::parse_named(src, name).map_err(|e| {
            EvalErr::Error(Box::new(Error {
                msg: e.msg,
                src: self.src.clone(),
                line: e.line,
                stack: Vec::new(),
            }))
        })?;
        let env = self.globals.clone();
        self.run_in_env(&stmts, &env, Vec::new())
    }

    /// Esegue uno script **come modulo** (come `FGNasalSys::loadModule`): le
    /// sue variabili diventano i membri di `globals.<module>` (e del globale
    /// omonimo), così `globals.string.replace` funziona come in FG.
    pub fn run_module(&mut self, src: &str, name: &str, module: &str) -> Result<Value> {
        self.src = Rc::from(name);
        let stmts = crate::parser::parse_named(src, name).map_err(|e| {
            EvalErr::Error(Box::new(Error {
                msg: e.msg,
                src: self.src.clone(),
                line: e.line,
                stack: Vec::new(),
            }))
        })?;
        // **`globals.nas` non crea un modulo: è il namespace globale.**
        // In FG `createModule()` esegue il file in `_globals[module]`, e per il
        // modulo `globals` quella entry **è** `_globals` stessa (riferimento
        // circolare): per questo `values`, `min`, `max`, `cmdarg`, … definiti in
        // `globals.nas` sono simboli globali. Con un namespace separato non lo
        // erano, e `fgdata` si fermava su `values` (`multiplayer.nas`) e su
        // `stat` (`io.nas`): misurato 2026-11-20.
        if module == "globals" {
            let env = self.globals.clone();
            env.define("arg", Value::vec(Vec::new()));
            let value = self.run_in_env(&stmts, &env, Vec::new())?;
            // `globals.globals = globals` (il ciclo che FG ha davvero).
            if let Some(module_value @ Value::Hash(_)) = self.globals.get("globals") {
                if let Value::Hash(g) = &module_value {
                    g.borrow_mut().set(
                        crate::value::Key::Str(Rc::from("globals")),
                        module_value.clone(),
                    );
                }
            }
            return Ok(value);
        }

        let env = Frame::chunk(&self.globals.clone());
        env.define("arg", Value::vec(Vec::new()));
        let value = self.run_in_env(&stmts, &env, Vec::new())?;

        // namespace del modulo → hash
        let mut h = crate::value::Hash::new();
        env.vars.for_each(|k, v| {
            if &**k != "arg" {
                h.set(crate::value::Key::Str(k.clone()), v.clone());
            }
        });
        let module_value = Value::hash(h);
        // **Il modulo esistente si arricchisce, non si sostituisce.**
        // FG (`createModule`): se `_globals[moduleName]` c'è già — è il caso dei
        // moduli scritti in C (`props`, `io`, `math`, `string`, `bits`, `canvas`)
        // — il file Nasal viene eseguito **in quell'hash** e i suoi `var` si
        // aggiungono. Sostituendolo, `math.nas` cancellava i membri del C e
        // `math.round` spariva ("No such member: round", `phi.nas`).
        let module_value = match self.globals.get(module) {
            Some(Value::Hash(existing)) => {
                if let Value::Hash(fresh) = &module_value {
                    let pairs: Vec<(crate::value::Key, Value)> =
                        fresh.borrow().iter().into_iter().collect();
                    for (k, v) in pairs {
                        existing.borrow_mut().set(k, v);
                    }
                }
                Value::Hash(existing)
            }
            _ => module_value,
        };
        self.globals.define(module, module_value.clone());
        // e dentro `globals`, che è l'hash dei moduli come in NasalSys
        if let Some(Value::Hash(g)) = self.globals.get("globals") {
            g.borrow_mut().set(
                crate::value::Key::Str(Rc::from(module)),
                module_value.clone(),
            );
        }
        Ok(value)
    }

    /// Esegue un sorgente (parse + run).
    pub fn run_source(&mut self, src: &str, name: &str, args: Vec<Value>) -> Result<Value> {
        self.src = Rc::from(name);
        let stmts = crate::parser::parse_named(src, name).map_err(|e| {
            EvalErr::Error(Box::new(Error {
                msg: e.msg,
                src: self.src.clone(),
                line: e.line,
                stack: Vec::new(),
            }))
        })?;
        self.run(&stmts, args)
    }

    fn exec_block(&mut self, stmts: &[Stmt], env: &Env) -> Result<Flow> {
        let mut last = Value::Nil;
        for st in stmts {
            if let Some(buf) = &mut self.trace {
                // Spento di default (`Interp::trace_on`): quando è acceso, una
                // voce per istruzione e un tetto di 64 bastano a ricostruire il
                // percorso che ha portato all'errore.
                if buf.len() >= 64 {
                    buf.remove(0);
                }
                buf.push((self.src.clone(), st.line()));
            }
            match self.exec(st, env)? {
                Flow::Normal(v) => last = v,
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal(last))
    }

    fn exec(&mut self, st: &Stmt, env: &Env) -> Result<Flow> {
        match st {
            Stmt::Block(body) => self.exec_block(body, env),
            Stmt::Expr(e, line) => {
                self.line = *line;
                let v = self.eval(e, env)?;
                Ok(Flow::Normal(v))
            }
            Stmt::Var(items, line) => {
                self.line = *line;
                let mut last = Value::Nil;
                for (name, init) in items {
                    let v = match init {
                        Some(e) => self.eval(e, env)?,
                        None => Value::Nil,
                    };
                    env.set_local(name.clone(), v.clone());
                    last = v;
                }
                Ok(Flow::Normal(last))
            }
            Stmt::If(arms, other, _) => {
                for (cond, body) in arms {
                    let v = self.eval(cond, env)?;
                    if self.truthy(&v)? {
                        return self.exec_block(body, env);
                    }
                }
                match other {
                    Some(body) => self.exec_block(body, env),
                    None => Ok(Flow::Normal(Value::Nil)),
                }
            }
            Stmt::While(cond, body, label, line) => {
                loop {
                    self.line = *line;
                    let v = self.eval(cond, env)?;
                    if !self.truthy(&v)? {
                        break;
                    }
                    match self.exec_block(body, env)? {
                        Flow::Break(None) => break,
                        Flow::Break(other) => {
                            if *label == other {
                                break;
                            }
                            return Ok(Flow::Break(other));
                        }
                        Flow::Continue(other) => {
                            // `continue` senza etichetta (o con la nostra) gira
                            // di nuovo; quello di un ciclo esterno si propaga.
                            if *label != other {
                                return Ok(Flow::Continue(other));
                            }
                            continue;
                        }
                        Flow::Normal(_) => {}
                    }
                }
                Ok(Flow::Normal(Value::Nil))
            }
            Stmt::For(init, cond, step, body, label, line) => {
                if let Some(init) = init {
                    self.exec(init, env)?;
                }
                loop {
                    self.line = *line;
                    if let Some(cond) = cond {
                        let v = self.eval(cond, env)?;
                        if !self.truthy(&v)? {
                            break;
                        }
                    }
                    match self.exec_block(body, env)? {
                        Flow::Break(None) => break,
                        Flow::Break(other) => {
                            if *label == other {
                                break;
                            }
                            return Ok(Flow::Break(other));
                        }
                        Flow::Continue(other) => {
                            // Il `continue` di **questo** ciclo salta allo step
                            // (`genLoop`: continue → update → test) e resta nel
                            // ciclo; quello di un ciclo esterno si propaga.
                            if *label != other {
                                return Ok(Flow::Continue(other));
                            }
                        }
                        Flow::Normal(_) => {}
                    }
                    if let Some(step) = step {
                        self.eval(step, env)?;
                    }
                }
                Ok(Flow::Normal(Value::Nil))
            }
            Stmt::Foreach(target, iter, body, label, line)
            | Stmt::ForIndex(target, iter, body, label, line) => {
                self.line = *line;
                let by_index = matches!(st, Stmt::ForIndex(..));
                let v = self.eval(iter, env)?;
                let items: Vec<Value> = match &v {
                    Value::Vec(items) => items.borrow().clone(),
                    _ => return self.err("foreach enumeration of non-vector"),
                };
                for (i, item) in items.into_iter().enumerate() {
                    let value = if by_index { Value::Num(i as f64) } else { item };
                    self.assign_lvalue(target, value, env)?;
                    match self.exec_block(body, env)? {
                        Flow::Break(None) => break,
                        Flow::Break(other) => {
                            // `break` con etichetta di un ciclo esterno: si
                            // propaga (nasal/lib.c: `continue LABEL`).
                            if *label == other {
                                break;
                            }
                            return Ok(Flow::Break(other));
                        }
                        Flow::Continue(None) | Flow::Normal(_) => {}
                        Flow::Continue(other) => {
                            if *label == other {
                                continue;
                            }
                            return Ok(Flow::Continue(other));
                        }
                    }
                }
                Ok(Flow::Normal(Value::Nil))
            }
            Stmt::Return(e, _) => {
                let v = match e {
                    Some(e) => self.eval(e, env)?,
                    None => Value::Nil,
                };
                Err(EvalErr::Return(v))
            }
            Stmt::Break(label, _) => Ok(Flow::Break(label.clone())),
            Stmt::Continue(label, _) => Ok(Flow::Continue(label.clone())),
        }
    }

    // ----------------------------------------------------------------------
    // Espressioni
    // ----------------------------------------------------------------------

    #[inline]
    fn truthy(&self, v: &Value) -> Result<bool> {
        match v.truthy() {
            Some(b) => Ok(b),
            None => self.err("non-scalar used in boolean context"),
        }
    }

    /// `numify`: numero, nil e stringhe convertibili.
    #[inline]
    fn numify(&self, v: &Value) -> Result<f64> {
        match v {
            Value::Num(n) => Ok(*n),
            Value::Nil => self.err("nil used in numeric context"),
            Value::Str(s) => match num::tonum(s) {
                Some(n) => Ok(n),
                None => self.err(format!("non-numeric string in numeric context: '{s}'")),
            },
            _ => self.err("non-scalar in numeric context"),
        }
    }

    /// `stringify`: stringa o numero formattato.
    ///
    /// Il messaggio è quello di FG («non-scalar in string context») con il
    /// **tipo** in parentesi: senza, in una catena `a ~ b ~ c` non si sa quale
    /// operando sia. Il confronto differenziale guarda stdout e codice
    /// d'uscita, non questi messaggi (corpus `nasal-diff.sh`).
    fn stringify(&self, v: &Value) -> Result<Value> {
        match v.to_str_value() {
            Some(s) => Ok(s),
            None => self.err(format!("non-scalar in string context ({})", v.type_name())),
        }
    }

    fn eval(&mut self, e: &Expr, env: &Env) -> Result<Value> {
        match e {
            Expr::Nil => Ok(Value::Nil),
            Expr::True => Ok(Value::Num(1.0)),
            Expr::False => Ok(Value::Num(0.0)),
            Expr::Num(n) => Ok(Value::Num(*n)),
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            // Locale risolto al parse: accesso diretto allo slot, senza
            // confronto di nomi (l'`OP_LOCAL` del C).
            Expr::Local(i) => Ok(env.slot(*i)),
            Expr::Stmt(st) => match self.exec(st, env)? {
                // Un ciclo in posizione di espressione vale nil; `return`
                // dentro di esso esce dalla funzione (propagato da `?`).
                Flow::Normal(_) => Ok(Value::Nil),
                Flow::Break(_) | Flow::Continue(_) => self.err("break/continue fuori da un ciclo"),
            },
            Expr::Seq(items) => {
                let mut last = Value::Nil;
                for e in items {
                    last = self.eval(e, env)?;
                }
                Ok(last)
            }
            Expr::Vec(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.eval(it, env)?);
                }
                Ok(Value::vec(out))
            }
            Expr::Hash(items) => {
                let mut h = Hash::new();
                for (k, v) in items {
                    let value = self.eval(v, env)?;
                    h.set(Key::Str(k.clone()), value);
                }
                Ok(Value::hash(h))
            }
            Expr::Var(name) => match env.get(name) {
                Some(v) => Ok(v),
                None => self.err(format!("undefined symbol: {name}")),
            },
            Expr::Me => env.get("me").ok_or_else(|| {
                EvalErr::Error(Box::new(self.make_err("me used outside of a method call")))
            }),
            Expr::Arg => env.get("arg").ok_or_else(|| {
                EvalErr::Error(Box::new(
                    self.make_err("arg used outside of a function call"),
                ))
            }),
            Expr::Func(def) => Ok(Value::Func(Rc::new(Func {
                def: def.clone(),
                env: env.clone(),
            }))),
            Expr::VarDecl(binding, value) => {
                let v = match value {
                    Some(e) => self.eval(e, env)?,
                    None => Value::Nil,
                };
                match binding {
                    VarBinding::One(name) => env.set_local(name.clone(), v.clone()),
                    VarBinding::Unpack(names) => {
                        // `OP_UNPACK`: serve un vettore abbastanza lungo
                        let Value::Vec(items) = &v else {
                            return self.err("short or invalid multi-assignment vector");
                        };
                        let items = items.borrow();
                        if items.len() < names.len() {
                            return self.err("short or invalid multi-assignment vector");
                        }
                        for (i, name) in names.iter().enumerate() {
                            env.set_local(name.clone(), items[i].clone());
                        }
                    }
                }
                Ok(v)
            }
            Expr::Return(value) => {
                let v = match value {
                    Some(e) => self.eval(e, env)?,
                    None => Value::Nil,
                };
                Err(EvalErr::Return(v))
            }
            Expr::Unary(op, inner) => {
                let v = self.eval(inner, env)?;
                match op {
                    UnOp::Neg => Ok(Value::Num(-self.numify(&v)?)),
                    UnOp::Not => Ok(Value::bool(!self.truthy(&v)?)),
                    UnOp::BitNeg => Ok(Value::Num(!(self.numify(&v)? as i32) as f64)),
                }
            }
            Expr::Binary(op, a, b) => self.binary(*op, a, b, env),
            Expr::Assign(op, target, value) => self.assign(*op, target, value, env),
            Expr::Ternary(c, a, b) => {
                let c = self.eval(c, env)?;
                if self.truthy(&c)? {
                    self.eval(a, env)
                } else {
                    self.eval(b, env)
                }
            }
            Expr::Member(obj, name, null_safe) => {
                let o = self.eval(obj, env)?;
                if *null_safe && o.is_nil() {
                    return Ok(Value::Nil);
                }
                self.get_member(&o, name)
            }
            Expr::Index(obj, idx) => {
                let o = self.eval(obj, env)?;
                let i = self.eval(idx, env)?;
                self.index(&o, &i)
            }
            Expr::Slice(obj, start, end) => {
                let o = self.eval(obj, env)?;
                let s = match start {
                    Some(s) => Some(self.eval(s, env)?),
                    None => None,
                };
                let e = match end {
                    Some(e) => Some(self.eval(e, env)?),
                    None => None,
                };
                self.slice(&o, s.as_ref(), e.as_ref())
            }
            Expr::Call(callee, args) => {
                let f = self.eval(callee, env)?;
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.push(self.eval(a, env)?);
                }
                self.call(&f, Value::Nil, values)
            }
            Expr::NamedCall(callee, pairs) => {
                let f = self.eval(callee, env)?;
                let named = self.eval_named(pairs, env)?;
                self.call_named(&f, Value::Nil, named)
            }
            Expr::NamedMethodCall(obj, name, pairs) => {
                let me = self.eval(obj, env)?;
                let f = self.get_member(&me, name)?;
                let named = self.eval_named(pairs, env)?;
                self.call_named(&f, me, named)
            }
            Expr::MethodCall(obj, name, args) => {
                let me = self.eval(obj, env)?;
                let f = self.get_member(&me, name)?;
                let mut values = Vec::with_capacity(args.len());
                for a in args {
                    values.push(self.eval(a, env)?);
                }
                self.call(&f, me, values)
            }
        }
    }

    fn binary(&mut self, op: BinOp, a: &Expr, b: &Expr, env: &Env) -> Result<Value> {
        // Corto circuito: `and`/`or` restituiscono l'operando (come la VM).
        if op == BinOp::And {
            let l = self.eval(a, env)?;
            return if self.truthy(&l)? {
                self.eval(b, env)
            } else {
                Ok(l)
            };
        }
        if op == BinOp::Or {
            let l = self.eval(a, env)?;
            return if self.truthy(&l)? {
                Ok(l)
            } else {
                self.eval(b, env)
            };
        }
        let l = self.eval(a, env)?;
        if op == BinOp::NullChain {
            // `a ?? b`: b solo se a è nil, altrimenti vale a
            return if l.is_nil() { self.eval(b, env) } else { Ok(l) };
        }
        let r = self.eval(b, env)?;
        match op {
            BinOp::Add => Ok(Value::Num(self.numify(&l)? + self.numify(&r)?)),
            BinOp::Sub => Ok(Value::Num(self.numify(&l)? - self.numify(&r)?)),
            BinOp::Mul => Ok(Value::Num(self.numify(&l)? * self.numify(&r)?)),
            BinOp::Div => Ok(Value::Num(self.numify(&l)? / self.numify(&r)?)),
            BinOp::Cat => match (&l, &r) {
                (Value::Vec(x), Value::Vec(y)) => {
                    let mut out = x.borrow().clone();
                    out.extend(y.borrow().iter().cloned());
                    Ok(Value::vec(out))
                }
                _ => {
                    let ls = self.stringify(&l)?;
                    let rs = self.stringify(&r)?;
                    let mut s = String::with_capacity(
                        ls.as_str().unwrap_or("").len() + rs.as_str().unwrap_or("").len(),
                    );
                    s.push_str(ls.as_str().unwrap_or(""));
                    s.push_str(rs.as_str().unwrap_or(""));
                    Ok(Value::str(&s))
                }
            },
            BinOp::Eq => Ok(Value::bool(equal(&l, &r))),
            BinOp::Neq => Ok(Value::bool(!equal(&l, &r))),
            BinOp::Lt => Ok(Value::bool(self.numify(&l)? < self.numify(&r)?)),
            BinOp::Lte => Ok(Value::bool(self.numify(&l)? <= self.numify(&r)?)),
            BinOp::Gt => Ok(Value::bool(self.numify(&l)? > self.numify(&r)?)),
            BinOp::Gte => Ok(Value::bool(self.numify(&l)? >= self.numify(&r)?)),
            BinOp::BitAnd => Ok(Value::Num(
                ((self.numify(&l)? as i32) & (self.numify(&r)? as i32)) as f64,
            )),
            BinOp::BitOr => Ok(Value::Num(
                ((self.numify(&l)? as i32) | (self.numify(&r)? as i32)) as f64,
            )),
            BinOp::BitXor => Ok(Value::Num(
                ((self.numify(&l)? as i32) ^ (self.numify(&r)? as i32)) as f64,
            )),
            BinOp::NullChain | BinOp::And | BinOp::Or => unreachable!("gestiti sopra"),
        }
    }

    fn assign(&mut self, op: AssignOp, target: &LValue, value: &Expr, env: &Env) -> Result<Value> {
        let rhs = self.eval(value, env)?;
        let v = if op == AssignOp::Set {
            rhs
        } else {
            let cur = self.read_lvalue(target, env)?;
            let b = match op {
                AssignOp::Add => BinOp::Add,
                AssignOp::Sub => BinOp::Sub,
                AssignOp::Mul => BinOp::Mul,
                AssignOp::Div => BinOp::Div,
                AssignOp::Cat => BinOp::Cat,
                AssignOp::BitAnd => BinOp::BitAnd,
                AssignOp::BitOr => BinOp::BitOr,
                AssignOp::BitXor => BinOp::BitXor,
                AssignOp::Set => unreachable!(),
            };
            self.num_bin(b, &cur, &rhs)?
        };
        self.assign_lvalue(target, v.clone(), env)?;
        Ok(v)
    }

    fn num_bin(&mut self, op: BinOp, l: &Value, r: &Value) -> Result<Value> {
        match op {
            BinOp::Add => Ok(Value::Num(self.numify(l)? + self.numify(r)?)),
            BinOp::Sub => Ok(Value::Num(self.numify(l)? - self.numify(r)?)),
            BinOp::Mul => Ok(Value::Num(self.numify(l)? * self.numify(r)?)),
            BinOp::Div => Ok(Value::Num(self.numify(l)? / self.numify(r)?)),
            // `~=` è `OP_CAT` in scrittura: come `~`, concatena **vettori** con
            // vettori (`code.c::evalCat`) e stringhe con tutto il resto. Era la
            // sola strada che mancava: `list ~= nodeList(i)` in
            // `fgdata/Nasal/props.nas` (`nodeList`) moriva con «non-scalar in
            // string context» e faceva fallire `aircraft.nas` (misurato
            // 2026-11-20).
            BinOp::Cat => match (l, r) {
                (Value::Vec(x), Value::Vec(y)) => {
                    let mut out = x.borrow().clone();
                    out.extend(y.borrow().iter().cloned());
                    Ok(Value::vec(out))
                }
                _ => {
                    let ls = self.stringify(l)?;
                    let rs = self.stringify(r)?;
                    let mut s = String::new();
                    s.push_str(ls.as_str().unwrap_or(""));
                    s.push_str(rs.as_str().unwrap_or(""));
                    Ok(Value::str(&s))
                }
            },
            BinOp::BitAnd => Ok(Value::Num(
                ((self.numify(l)? as i32) & (self.numify(r)? as i32)) as f64,
            )),
            BinOp::BitOr => Ok(Value::Num(
                ((self.numify(l)? as i32) | (self.numify(r)? as i32)) as f64,
            )),
            BinOp::BitXor => Ok(Value::Num(
                ((self.numify(l)? as i32) ^ (self.numify(r)? as i32)) as f64,
            )),
            _ => self.err("operatore non valido in un'assegnazione composta"),
        }
    }

    fn read_lvalue(&mut self, target: &LValue, env: &Env) -> Result<Value> {
        match target {
            LValue::Slot(i) => Ok(env.slot(*i)),
            LValue::Symbol(name) | LValue::Local(name) => match env.get(name) {
                Some(v) => Ok(v),
                None => self.err(format!("undefined symbol: {name}")),
            },
            LValue::Member(obj, name) => {
                let o = self.eval(obj, env)?;
                self.get_member(&o, name)
            }
            LValue::Index(obj, idx) => {
                let o = self.eval(obj, env)?;
                let i = self.eval(idx, env)?;
                self.index(&o, &i)
            }
            LValue::Tuple(_) => self.err("assegnazione multipla non leggibile"),
        }
    }

    fn assign_lvalue(&mut self, target: &LValue, value: Value, env: &Env) -> Result<()> {
        match target {
            LValue::Symbol(name) => {
                if env.get(name).is_none() {
                    // Nasal: un simbolo nuovo finisce nel namespace locale (e
                    // **non** in uno slot: un locale dichiarato più avanti non
                    // è ancora visibile)
                    env.define(name, value.clone());
                } else {
                    env.set(name.clone(), value);
                }
                Ok(())
            }
            LValue::Slot(i) => {
                env.set_slot(*i, value);
                Ok(())
            }
            LValue::Local(name) => {
                env.set_local(name.clone(), value);
                Ok(())
            }
            LValue::Member(obj, name) => {
                let o = self.eval(obj, env)?;
                match o {
                    Value::Hash(h) => {
                        h.borrow_mut().set(Key::Str(name.clone()), value);
                        Ok(())
                    }
                    Value::Ghost(g) => {
                        if self.app_set_member(g, name, &value) {
                            Ok(())
                        } else {
                            self.err(format!("non-object member assignment: {name}"))
                        }
                    }
                    _ => self.err(format!("non-object member assignment: {name}")),
                }
            }
            LValue::Tuple(targets) => {
                let Value::Vec(items) = &value else {
                    return self.err("short or invalid multi-assignment vector");
                };
                let items = items.borrow().clone();
                if items.len() < targets.len() {
                    return self.err("short or invalid multi-assignment vector");
                }
                for (t, v) in targets.iter().zip(items) {
                    self.assign_lvalue(t, v, env)?;
                }
                Ok(())
            }
            LValue::Index(obj, idx) => {
                let o = self.eval(obj, env)?;
                let i = self.eval(idx, env)?;
                match o {
                    Value::Vec(v) => {
                        let n = self.vec_index(&v, &i)?;
                        v.borrow_mut()[n] = value;
                        Ok(())
                    }
                    Value::Hash(h) => {
                        let k = Key::from_value(&i).ok_or_else(|| {
                            EvalErr::Error(Box::new(self.make_err("container index not scalar")))
                        })?;
                        h.borrow_mut().set(k, value);
                        Ok(())
                    }
                    _ => self.err("insert into non-container"),
                }
            }
        }
    }

    fn make_err(&self, msg: impl Into<String>) -> Error {
        Error {
            msg: msg.into(),
            src: self.src.clone(),
            line: self.line,
            // La pila delle chiamate: è ciò che rende leggibile un errore
            // dentro un listener o una procedura (`callback`, `invoke`, …).
            // Il C la stampa come "called from: …"; anche noi (`Error::render`).
            stack: self
                .frames
                .iter()
                .map(|f| (f.src.clone(), f.line))
                .collect(),
        }
    }

    fn vec_index(&self, v: &Rc<RefCell<Vec<Value>>>, idx: &Value) -> Result<usize> {
        let n = v.borrow().len();
        let mut i = self.numify(idx)? as i32;
        if i < 0 {
            i += n as i32;
        }
        if i < 0 || i as usize >= n {
            return self.err(format!("vector index {i} out of bounds (size: {n})"));
        }
        Ok(i as usize)
    }

    fn index(&mut self, obj: &Value, idx: &Value) -> Result<Value> {
        if !idx.is_scalar() {
            return self.err("container index not scalar");
        }
        match obj {
            Value::Vec(v) => {
                let i = self.vec_index(v, idx)?;
                Ok(v.borrow()[i].clone())
            }
            Value::Str(s) => {
                let bytes = s.as_bytes();
                let mut i = self.numify(idx)? as i32;
                if i < 0 {
                    i += bytes.len() as i32;
                }
                if i < 0 || i as usize >= bytes.len() {
                    return self.err(format!(
                        "string index {i} out of bounds (size: {})",
                        bytes.len()
                    ));
                }
                Ok(Value::Num(bytes[i as usize] as f64))
            }
            Value::Hash(h) => {
                let k = Key::from_value(idx).ok_or_else(|| {
                    EvalErr::Error(Box::new(self.make_err("container index not scalar")))
                })?;
                Ok(h.borrow().get(&k).unwrap_or(Value::Nil))
            }
            _ => self.err("extract from non-container"),
        }
    }

    fn slice(&mut self, obj: &Value, start: Option<&Value>, end: Option<&Value>) -> Result<Value> {
        let Value::Vec(items) = obj else {
            return self.err("cannot slice non-vector");
        };
        let items = items.borrow();
        let bound = |this: &Self, v: Option<&Value>, is_end: bool| -> Result<i32> {
            let sz = items.len() as i32;
            let mut i = match v {
                None => {
                    if is_end {
                        -1
                    } else {
                        0
                    }
                }
                Some(v) => this.numify(v)? as i32,
            };
            if v.is_none() && sz == 0 {
                return Ok(i);
            }
            if i < 0 {
                i += sz;
            }
            if i < 0 || i >= sz {
                return this.err(format!("slice index {i} out of bounds (size: {sz})"));
            }
            Ok(i)
        };
        let lo = bound(self, start, false)?;
        let hi = bound(self, end, true)?;
        let mut out = Vec::new();
        let mut i = lo;
        while i <= hi {
            out.push(items[i as usize].clone());
            i += 1;
        }
        Ok(Value::vec(out))
    }

    /// Accesso a un membro (`getMember` di code.c): hash, `parents`, ghost.
    pub fn get_member(&mut self, obj: &Value, name: &str) -> Result<Value> {
        match obj {
            Value::Hash(h) => {
                if let Some(v) = h.borrow().get(&Key::Str(Str::from(name))) {
                    return Ok(v.clone());
                }
                // Ereditarietà: `parents: [ ... ]` (Nasal 1.x)
                let parents = h.borrow().get(&Key::Str(Str::from("parents")));
                if let Some(Value::Vec(parents)) = parents {
                    let list = parents.borrow().clone();
                    for p in list {
                        if let Ok(v) = self.get_member(&p, name) {
                            return Ok(v);
                        }
                    }
                }
                self.err(format!("No such member: {name}"))
            }
            Value::Ghost(g) => match self.app_member(*g, name) {
                Some(v) => Ok(v),
                None => self.err(format!("No such member: {name}")),
            },
            _ => self.err(format!(
                "While accessing member '{name}': Type {} is not an object, it cannot have members",
                obj.type_name()
            )),
        }
    }

    // ----------------------------------------------------------------------
    // Chiamate
    // ----------------------------------------------------------------------

    pub fn call(&mut self, f: &Value, me: Value, args: Vec<Value>) -> Result<Value> {
        // Chiamata senza namespace del chiamante (i builtin): si usa il globale.
        self.call_in(f, me, args, None, &self.globals.clone())
    }

    /// `call()` con il namespace in più di Nasal (`lib.c`, `f_call`): i suoi
    /// membri entrano nel namespace della chiamata, come gli argomenti con nome.
    pub fn call_with_ns(
        &mut self,
        f: &Value,
        me: Value,
        args: Vec<Value>,
        ns: Option<Value>,
    ) -> Result<Value> {
        let globals = self.globals.clone();
        self.call_in(f, me, args, ns, &globals)
    }

    /// `call` con il namespace del **chiamante** esplicito: serve al `caller()`
    /// (`lib.c`, `f_caller`), che restituisce quel namespace come hash.
    pub fn call_in(
        &mut self,
        f: &Value,
        me: Value,
        args: Vec<Value>,
        ns: Option<Value>,
        caller_env: &Env,
    ) -> Result<Value> {
        // A/B provvisorio (`docs/backlog.md` §3 punto 0): con
        // `FG_NASAL_INCLUDE_NS=caller` un **chunk** (nessun locale: è ciò che
        // produce `compile`, cioè `io.include`) chiamato con un namespace gira
        // dentro quel namespace, come `naCall(…, callns)` in `code.c`.
        if let (Value::Func(func), Some(Value::Hash(h))) = (f, &ns)
            && func.def.locals.is_empty()
            && let Some(target) = h.borrow().frame_env()
            && crate::builtins::include_in_caller_ns()
        {
            let saved_src = std::mem::replace(&mut self.src, func.def.src.clone());
            let saved_line = self.line;
            let result = self.exec_block(&func.def.body, &target);
            self.src = saved_src;
            self.line = saved_line;
            return match result {
                Ok(Flow::Normal(v)) => Ok(v),
                Ok(Flow::Break(_) | Flow::Continue(_)) => {
                    self.err("break/continue fuori da un ciclo")
                }
                Err(EvalErr::Return(v)) => Ok(v),
                Err(e) => Err(e),
            };
        }
        match f {
            Value::Builtin(name) => builtins::call(self, name, &me, &args),
            Value::Func(func) => {
                if self.depth >= self.max_depth {
                    return self.err("function call recursion depth exceeded");
                }
                // Frame di **funzione**: slot dimensionati dalla tabella dei
                // locali (parametri + `var`), letture statiche per indice.
                let env = Frame::func_frame(
                    &func.env.clone(),
                    func.def.locals.clone(),
                    func.def.locals.len(),
                );
                env.define("me", me);
                env.define("arg", Value::vec(args.clone()));
                if let Some(Value::Hash(extra)) = &ns {
                    let pairs: Vec<(crate::value::Key, Value)> =
                        extra.borrow().iter().into_iter().collect();
                    for (k, v) in pairs {
                        env.define(&k.to_value().to_string(), v);
                    }
                }

                // Parametri posizionali + default + variadico
                for (i, p) in func.def.params.iter().enumerate() {
                    let v = match args.get(i) {
                        Some(v) => v.clone(),
                        None => match &func.def.defaults[i] {
                            Some(d) => self.eval(d, &env)?,
                            None => Value::Nil,
                        },
                    };
                    // Lo slot è la prima occorrenza del nome nella tabella; se
                    // non c'è (funzione costruita a mano) resta un nome.
                    env.set_local(p.clone(), v);
                }
                if let Some(rest) = &func.def.rest {
                    let extra: Vec<Value> =
                        args.iter().skip(func.def.params.len()).cloned().collect();
                    env.set_local(rest.clone(), Value::vec(extra));
                }

                self.depth += 1;
                self.frames.push(CallFrame {
                    env: caller_env.clone(),
                    func: Value::Func(func.clone()),
                    src: self.src.clone(),
                    line: self.line,
                });
                // Un errore **dentro** una funzione si attribuisce al file in cui
                // la funzione è definita, non all'ultimo file eseguito: senza
                // questo, una callback di un file incluso veniva riportata su
                // `std.nas` (l'ultimo `io.include`) con una riga che era un
                // commento, e la diagnosi era inutile.
                let saved_src = std::mem::replace(&mut self.src, func.def.src.clone());
                let saved_line = self.line;
                let result = self.exec_block(&func.def.body, &env);
                self.frames.pop();
                self.depth -= 1;
                self.src = saved_src;
                self.line = saved_line;
                match result {
                    // Ritorno implicito: l'ultimo valore del corpo
                    Ok(Flow::Normal(v)) => Ok(v),
                    Ok(Flow::Break(_) | Flow::Continue(_)) => {
                        self.err("break/continue fuori da un ciclo")
                    }
                    Err(EvalErr::Return(v)) => Ok(v),
                    Err(e) => Err(e),
                }
            }
            other => self.err(format!("call of non-function ({})", other.type_name())),
        }
    }

    /// Pila delle chiamate (per `caller()`): `(sorgente, riga)`.
    /// Nome del sorgente in esecuzione (per `caller()` e i messaggi).
    pub fn source_name(&self) -> Rc<str> {
        self.src.clone()
    }

    /// Riga corrente nel sorgente in esecuzione.
    pub fn source_line(&self) -> u32 {
        self.line
    }

    /// Accende/spegne l'anello di trace delle istruzioni.
    pub fn trace_on(&mut self, on: bool) {
        self.trace = on.then(Vec::new);
    }

    /// Le ultime istruzioni eseguite (dalla più vecchia), se il trace è acceso.
    pub fn trace_tail(&self) -> Option<&[(Rc<str>, u32)]> {
        self.trace.as_deref()
    }

    pub fn call_frames(&self) -> &[CallFrame] {
        &self.frames
    }

    /// Riga corrente del sorgente (per i messaggi d'errore dei binding).
    pub fn current_line(&self) -> u32 {
        self.line
    }

    /// Valuta le coppie `nome: valore` di una chiamata con nomi.
    fn eval_named(&mut self, pairs: &[(Str, Expr)], env: &Env) -> Result<Hash> {
        let mut h = Hash::new();
        for (k, e) in pairs {
            let v = self.eval(e, env)?;
            h.set(Key::Str(k.clone()), v);
        }
        Ok(h)
    }

    /// Chiamata con argomenti con nome (`OP_FCALLH`): l'hash diventa il
    /// namespace della funzione, i parametri obbligatori devono esserci.
    pub fn call_named(&mut self, f: &Value, me: Value, named: Hash) -> Result<Value> {
        let Value::Func(func) = f else {
            return self.err("native functions have no named arguments");
        };
        if self.depth >= self.max_depth {
            return self.err("call stack overflow");
        }
        let env = Frame::func_frame(
            &func.env.clone(),
            func.def.locals.clone(),
            func.def.locals.len(),
        );
        for (k, v) in named.iter() {
            let name: Str = match k {
                Key::Str(s) => s.clone(),
                Key::Num(bits) => Str::from(num::fromnum(f64::from_bits(bits))),
            };
            env.vars.insert(name, v.clone());
        }
        env.define("me", me);

        // `checkNamedArgs`: obbligatori presenti, default per gli opzionali,
        // vettore vuoto per il variadico.
        for p in &func.def.params {
            if !env.has(p) {
                return self.err(format!("Missing arg: {p}"));
            }
        }
        for (p, default) in func.def.params.iter().zip(func.def.defaults.iter()) {
            if !env.has(p) {
                let v = match default {
                    Some(d) => self.eval_default(d)?,
                    None => Value::Nil,
                };
                env.set_local(p.clone(), v);
            }
        }
        if let Some(rest) = &func.def.rest {
            if !env.has(rest) {
                env.set_local(rest.clone(), Value::new_vec());
            }
        }

        self.depth += 1;
        let saved_line = self.line;
        let result = self.exec_block(&func.def.body, &env);
        self.depth -= 1;
        self.line = saved_line;
        match result {
            Ok(Flow::Normal(v)) => Ok(v),
            Ok(Flow::Break(_) | Flow::Continue(_)) => self.err("break/continue fuori da un ciclo"),
            Err(EvalErr::Return(v)) => Ok(v),
            Err(e) => Err(e),
        }
    }

    /// Default di un parametro (costante o espressione).
    fn eval_default(&mut self, e: &Expr) -> Result<Value> {
        let globals = self.globals.clone();
        self.eval(e, &globals)
    }

    /// `rand()` di Nasal.
    pub fn rand(&mut self) -> f64 {
        self.next_rand()
    }

    /// Scrive su `print` (accumula in `out`).
    pub fn print(&mut self, s: &str) {
        self.out.push_str(s);
    }

    /// Chiama una funzione con argomenti già valutati (per i binding Rust).
    pub fn call_global(&mut self, name: &str, args: Vec<Value>) -> Result<Value> {
        match self.globals.get(name) {
            Some(f) => self.call(&f, Value::Nil, args),
            None => self.err(format!("undefined symbol: {name}")),
        }
    }
}

/// `naEqual`: identità per i riferimenti, confronto numerico con conversione
/// delle stringhe, uguaglianza di stringhe esatta.
pub fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::Nil, _) | (_, Value::Nil) => false,
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Vec(x), Value::Vec(y)) => Rc::ptr_eq(x, y),
        (Value::Hash(x), Value::Hash(y)) => Rc::ptr_eq(x, y),
        (Value::Func(x), Value::Func(y)) => Rc::ptr_eq(x, y),
        (Value::Builtin(x), Value::Builtin(y)) => x == y,
        (Value::Ghost(x), Value::Ghost(y)) => x == y,
        (Value::Num(_), Value::Str(_)) | (Value::Str(_), Value::Num(_)) => {
            match (a.to_num_value(), b.to_num_value()) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            }
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str) -> String {
        let mut it = Interp::new();
        match it.run_source(src, "<test>", Vec::new()) {
            Ok(_) => it.out,
            Err(e) => panic!("errore: {}", e.render()),
        }
    }

    #[test]
    fn arithmetic_and_print() {
        assert_eq!(
            run(r#"print(1 + 2 * 3, " ", 7 / 2, " ", 1 / 3);"#),
            "7 3.5 0.3333333333333333"
        );
    }

    #[test]
    fn strings_concat_and_format() {
        assert_eq!(run(r#"print("a" ~ 1 ~ "b" ~ 0.1);"#), "a1b0.1");
    }

    #[test]
    fn closures_share_the_enclosing_namespace() {
        assert_eq!(
            run(r#"
            var n = 0;
            var inc = func() { n += 1; };
            inc(); inc(); inc();
            print(n);
        "#),
            "3"
        );
    }

    #[test]
    fn loops_and_control_flow() {
        assert_eq!(
            run(r#"
            var s = "";
            for (var i = 0; i < 5; i += 1) {
              if (i == 3) continue;
              if (i == 4) break;
              s ~= i;
            }
            foreach (v; [7, 8]) s ~= "-" ~ v;
            forindex (i; ["a"]) s ~= i;
            print(s);
        "#),
            "012-7-80"
        );
    }

    #[test]
    fn hash_and_vector_basics() {
        assert_eq!(
            run(r#"
            var h = { a: 1, "b": 2 };
            h.c = 3;
            var v = [10, 20, 30];
            v[1] = 99;
            print(size(h), " ", h.a + h["b"] + h.c, " ", v[1], " ", size(v[0:2]));
        "#),
            "3 6 99 3" // v[0:2] è inclusivo (evalSlice2 di code.c)
        );
    }

    #[test]
    fn defaults_and_varargs() {
        assert_eq!(
            run(r#"
            var f = func(a, b = 10, ...rest) { return a + b + size(rest); };
            print(f(1), " ", f(1, 2), " ", f(1, 2, 3, 4));
        "#),
            "11 3 5"
        );
    }

    fn err_msg(src: &str) -> String {
        let mut it = Interp::new();
        match it.run_source(src, "<t>", Vec::new()) {
            Err(EvalErr::Error(e)) => e.msg,
            Err(EvalErr::Return(_)) => panic!("return inatteso"),
            Ok(v) => panic!("atteso un errore, ottenuto {v:?}"),
        }
    }

    #[test]
    fn runtime_errors_are_nasal_messages() {
        assert_eq!(err_msg("print(1 + nil);"), "nil used in numeric context");
        assert_eq!(err_msg("print(nope);"), "undefined symbol: nope");
        assert_eq!(
            err_msg("var v = [1]; print(v[3]);"),
            "vector index 3 out of bounds (size: 1)"
        );
    }

    #[test]
    fn functions_return_the_last_value() {
        // In Nasal il corpo restituisce l'ultimo valore valutato
        assert_eq!(run("print(func() { var y = 2; }());"), "2");
        assert_eq!(run("print(func() { 3; 4; }());"), "4");
        assert_eq!(run("print(func(a, b) a > b ? a : b(3, 5));"), "");
        assert_eq!(
            run("var max = func(a, b) a > b ? a : b; print(max(3, 5));"),
            "5"
        );
        assert_eq!(
            run("var f = func(x) if (x) 7 else 8; print(f(1), f(0));"),
            "78"
        );
        assert_eq!(
            run("var f = func(a) { a or (return 5); 9; }; print(f(0), f(1));"),
            "59"
        );
    }

    #[test]
    fn var_is_an_expression_and_unpacks() {
        assert_eq!(
            run(r#"
            if ((var z = 5) != nil) print(z);
            var (x, y) = [7, 8];
            print("|", x, y);
            print("|", size((var w = [1, 2])));
        "#),
            "5|78|2"
        );
        assert_eq!(
            err_msg("var (p, q, r) = [1, 2];"),
            "short or invalid multi-assignment vector"
        );
    }
}

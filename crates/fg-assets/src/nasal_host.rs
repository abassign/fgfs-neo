//! Binding di FlightGear per l'interprete Nasal (`crate::nasal_host`).
//!
//! Implementa il lato applicativo di [`fg_nasal::Host`]:
//!
//! | FG (`src/Scripting/…`) | qui |
//! |---|---|
//! | `nasal-props.cxx`: `setprop`, `getprop`, `setlistener` | [`FgNasalHost::call`] |
//! | `props.Node` (`NasalSys.cxx`, cppbind) | ghost `props.Node` con [`FgNasalHost::member`] |
//! | `SGEventMgr` / `settimer` / `maketimer` | [`Timer`] + [`FgNasalHost::tick`] |
//! | `iolib.cxx`: `io.include`, `io.read_properties` | [`FgNasalHost::io_include`] |
//! | `mathlib.c`: modulo `math` | [`math_module`] |
//!
//! Le proprietà vivono in un [`fg_props::Tree`]: Nasal scrive, le animazioni
//! leggono, e i listener collegano i due (la coda dei cambi viene svuotata da
//! `tick`, quindi i callback arrivano dopo l'evento, non dentro il `setprop`).

use std::path::{Path, PathBuf};
use std::rc::Rc;

use fg_nasal::{Interp, Value};
use fg_props::{Change, PropValue, Tree};

/// Tag dei ghost: nodo di proprietà e timer.
pub const NODE_TAG: &str = "props.Node";

/// Primitive di basso livello del modulo `props` (`nasal-props.cxx`).
pub const LOWLEVEL_PROPS: &[&str] = &[
    "_globals",
    "_new",
    "_getType",
    "_getName",
    "_getIndex",
    "_getParent",
    "_equals",
    "_getValue",
    "_setValue",
    "_setValues",
    "_setIntValue",
    "_setBoolValue",
    "_toggleBoolValue",
    "_setDoubleValue",
    "_adjustValue",
    "_setChildren",
    "_getChild",
    "_getNode",
    "_getChildren",
    "_addChild",
    "_addChildren",
    "_removeChild",
    "_removeChildren",
    "_removeAllChildren",
    "_getAttribute",
    "_setAttribute",
    "_alias",
    "_unalias",
    "_getAliasTarget",
    "_isNumeric",
    "_isInt",
    "_location",
];
pub const TIMER_TAG: &str = "Timer";

/// Un oggetto `canvas.new(...)`: la superficie che i pannelli dell'aereo
/// disegnano (il collimatore SFOM-83A del G91, le gauge della livrea).
pub const CANVAS_TAG: &str = "Canvas";
/// Un `createGroup()`/`createChild("…")` dentro una Canvas.
pub const ELEMENT_TAG: &str = "Canvas.Element";

/// What an aircraft's canvas scripts **declared**, recorded as data.
///
/// FlightGear's Canvas is a 2D scene graph rasterised into a texture. The
/// renderer does not draw it yet — but the scripts must run (they also drive
/// switches and lights), and the scene they build is the input a renderer needs,
/// so it is kept here instead of being thrown away (`undefined symbol: canvas`
/// used to stop `set_livery.nas` and the collimator script mid-way).
#[derive(Clone, Debug, Default)]
pub struct CanvasRecord {
    pub name: String,
    pub size: [u32; 2],
    /// `setColorBackground(r, g, b, a)`.
    pub background: [f32; 4],
    /// `<object-name>` of the meshes this canvas is plotted on (`addPlacement`).
    pub placements: Vec<String>,
    pub elements: Vec<CanvasElementRecord>,
}

#[derive(Clone, Debug, Default)]
pub struct CanvasElementRecord {
    /// `createChild("image" | "text" | "group" | "path" | …)`.
    pub kind: String,
    /// Index of the parent element, `None` for a root group.
    pub parent: Option<usize>,
    pub file: Option<String>,
    pub text: String,
    pub translation: [f32; 2],
    pub size: [f32; 2],
    pub scale: [f32; 2],
    pub visible: bool,
}

/// Un timer armato da `settimer`/`maketimer`.
pub struct Timer {
    pub interval: f64,
    pub remaining: f64,
    pub func: Value,
    /// `me` della callback (`maketimer(n, self, func)`)
    pub me: Value,
    pub running: bool,
    /// `settimer` e `maketimer(...).singleShot(1)`: si spegne dopo il primo giro
    pub single_shot: bool,
}

/// Host Nasal con l'albero delle proprietà FG.
pub struct FgNasalHost {
    pub tree: Tree,
    /// `setlistener`: (id, percorso, funzione)
    listeners: Vec<(u64, String, Value)>,
    /// Cambi scritti nell'albero dall'ultimo `tick` (script e sync): servono a
    /// rimandare i comandi `/fdm/jsbsim/**` all'FDM — è così che gli script
    /// dell'aereo azionano gli interruttori, esattamente come un clic.
    written: Vec<(String, fg_props::PropValue)>,
    /// Valori arrivati **da fuori** (lo specchio scena→script: FDM, renderer,
    /// pannelli). Devono svegliare i listener ma non tornare all'FDM come
    /// comandi, e `discard_pending_changes` non li deve buttare via: senza questo
    /// gli script dell'aereo non vedevano **nessun** cambiamento esterno e un
    /// listener come quello dell'avviamento motore non scattava mai (C155).
    external_changes: Vec<Change>,
    /// Superfici Canvas dichiarate dagli script (dato, vedi [`CanvasRecord`]).
    canvases: Vec<CanvasRecord>,
    /// Metodi Canvas che abbiamo ignorato (una volta ciascuno) e quante volte.
    canvas_ignored: std::collections::BTreeMap<String, usize>,
    timers: Vec<Timer>,
    next_timer: u64,
    /// cartelle di ricerca per gli include
    /// cartelle dove cercare i file relativi (`Nasal/…`, `Aircraft/…`)
    pub search: Vec<PathBuf>,
    /// contatore per i nodi "staccati" (`props.Node.new`)
    pub(crate) detached: u64,
    /// callback Nasal da eseguire (listener, timer): le esegue `Interp::pump`
    callbacks: Vec<(Value, Value, Vec<Value>)>,
    /// script da eseguire subito (`io.include`), come in FG
    scripts: Vec<(String, String)>,
    /// radice per `read_properties`: `/nasal/io`
    pub(crate) log_prefix: String,
    /// tempo virtuale dell'host (secondi): `systime()`, timer, riproducibilità
    pub clock: f64,
    /// `gui.Dialog`: dialoghi che gli script dell'aereo hanno chiesto di aprire
    /// (`gui.Dialog.new(id, path).open()`). È il "sistema" (in FG la PUI) a
    /// mostrarli: qui li mostra il launcher (C74).
    dialogs_open: Vec<(String, String)>,
    /// Storico delle richieste (anche se poi l'aereo le richiude): serve alla
    /// diagnostica "cosa ha chiesto la regia".
    dialogs_seen: Vec<(String, String)>,
    /// Ultimo dialogo creato: PUI non passa `me` alle callback di un oggetto
    /// Nasal, quindi `open()`/`close()` si riferiscono a questo.
    dialog_current: Option<(String, String)>,
}

impl Default for FgNasalHost {
    fn default() -> Self {
        Self::new()
    }
}

impl FgNasalHost {
    pub fn new() -> Self {
        FgNasalHost {
            tree: Tree::new(),
            listeners: Vec::new(),
            written: Vec::new(),
            external_changes: Vec::new(),
            canvases: Vec::new(),
            canvas_ignored: std::collections::BTreeMap::new(),
            timers: Vec::new(),
            next_timer: 0,
            search: Vec::new(),
            detached: 0,
            callbacks: Vec::new(),
            scripts: Vec::new(),
            clock: 0.0,
            dialogs_open: Vec::new(),
            dialogs_seen: Vec::new(),
            dialog_current: None,
            log_prefix: "/nasal".into(),
        }
    }

    /// Installa i globali FG nell'interprete (`setprop`, `props`, `io`, `math`…).
    pub fn install(&self, it: &mut Interp) {
        let g = it.globals.clone();
        let mut globals: Vec<&'static str> = vec![
            "setprop",
            "getprop",
            "setlistener",
            "removelistener",
            "settimer",
            "maketimer",
            "aircraft",
            "logprint",
            "_fgcommand",
            "makesingleshot",
            "_setlistener",
            "addcommand",
            "removecommand",
            "_cmdarg",
            "_interpolate",
            "srand",
            "abort",
            "directory",
            "resolvepath",
            "finddata",
            "md5",
            "systime",
            "maketimestamp",
        ];
        // `props.nas` chiama le primitive come funzioni globali
        globals.extend_from_slice(LOWLEVEL_PROPS);
        for name in globals {
            g.define(name, Value::Builtin(static_name(name)));
        }
        // props = { globals: <nodo radice>, Node: { new: … }, wrap: … }
        let mut props = fg_nasal::value::Hash::new();
        props.set(
            fg_nasal::value::Key::Str(Rc::from("globals")),
            Value::ghost(NODE_TAG, self.tree.root() as u64),
        );
        let mut node_class = fg_nasal::value::Hash::new();
        for (k, f) in [("new", "props.Node.new"), ("wrap", "props.Node.wrap")] {
            node_class.set(fg_nasal::value::Key::Str(Rc::from(k)), Value::Builtin(f));
        }
        props.set(
            fg_nasal::value::Key::Str(Rc::from("Node")),
            Value::hash(node_class),
        );
        g.define("props", Value::hash(props));

        // gui = { Dialog: { new: … } } — in FG `gui` è il modulo Nasal che
        // costruisce i widget PUI; qui `Dialog` è la richiesta di mostrare un
        // dialogo (lo rende il launcher). Stessa firma: `gui.Dialog.new(id, path)`.
        let mut dialog_class = fg_nasal::value::Hash::new();
        dialog_class.set(
            fg_nasal::value::Key::Str(Rc::from("new")),
            Value::Builtin("gui.Dialog.new"),
        );
        let mut gui = fg_nasal::value::Hash::new();
        gui.set(
            fg_nasal::value::Key::Str(Rc::from("Dialog")),
            Value::hash(dialog_class),
        );
        g.define("gui", Value::hash(gui));

        // io = { include, read_properties, write_properties, stat }
        let mut io = fg_nasal::value::Hash::new();
        for f in [
            "io.include",
            "io.read_properties",
            "io.write_properties",
            "io.stat",
            "io.readfile",
            "io.writefile",
        ] {
            let short = f.rsplit('.').next().unwrap_or(f);
            io.set(
                fg_nasal::value::Key::Str(Rc::from(short)),
                Value::Builtin(f),
            );
        }
        g.define("io", Value::hash(io));
        g.define("math", math_module());
        // `canvas.new(...)` / `Canvas.new(...)`: FG's Canvas entry points.
        let mut canvas = fg_nasal::value::Hash::new();
        canvas.set(
            fg_nasal::value::Key::Str(Rc::from("new")),
            Value::Builtin("canvas.new"),
        );
        let mut canvas_class = fg_nasal::value::Hash::new();
        canvas_class.set(
            fg_nasal::value::Key::Str(Rc::from("new")),
            Value::Builtin("canvas.new"),
        );
        canvas.set(
            fg_nasal::value::Key::Str(Rc::from("Canvas")),
            Value::hash(canvas_class),
        );
        g.define("canvas", Value::hash(canvas));
        // le funzioni di mathlib esistono anche come globali: `math.nas` di
        // fgdata usa `ln`, e gli aerei usano `abs`, `pow`, `sin`, … senza `math.`
        for (name, builtin) in MATH_FNS {
            g.define(name, Value::Builtin(builtin));
        }
        // costanti di log esposte da NasalSys (valori di sgDebugPriority)
        for (name, value) in [
            ("LOG_BULK", 1.0),
            ("LOG_DEBUG", 2.0),
            ("LOG_INFO", 3.0),
            ("LOG_WARN", 4.0),
            ("LOG_ALERT", 5.0),
            ("LOG_POPUP", 6.0),
            ("DEV_WARN", 7.0),
            ("DEV_ALERT", 8.0),
            ("MANDATORY_INFO", 9.0),
        ] {
            g.define(name, Value::Num(value));
        }
        // `globals` è l'hash dei moduli (in FG *è* il namespace globale):
        // gli script lo usano come `globals.string.replace`, `globals.props`…
        let mut modules = fg_nasal::value::Hash::new();
        for name in ["props", "io", "math"] {
            if let Some(v) = g.get(name) {
                modules.set(fg_nasal::value::Key::Str(Rc::from(name)), v);
            }
        }
        let modules = Value::hash(modules);
        g.define("globals", modules.clone());
        let short = |full: &str| full.to_string();
        let _ = short;
    }

    /// Cerca un file fra le cartelle note (`io.include`, `read_properties`).
    pub fn resolve(&self, path: &str) -> Option<PathBuf> {
        let p = Path::new(path);
        if p.is_absolute() && p.is_file() {
            return Some(p.to_path_buf());
        }
        // `Aircraft/<nome>/…` → percorso relativo alla radice dell'aereo
        let rel = path
            .strip_prefix("Aircraft/")
            .and_then(|r| r.split_once('/'));
        for base in &self.search {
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

    /// `setlistener` / `_setlistener`: `(path, func, initial, persistent)`.
    fn add_listener_from_nasal(&mut self, args: &[Value]) -> Result<Value, String> {
        let path = args
            .first()
            .and_then(|v| v.to_str_value())
            .and_then(|v| match v {
                Value::Str(s) => Some(s.to_string()),
                _ => None,
            })
            .ok_or("setlistener(path, func)")?;
        let func = args.get(1).cloned().unwrap_or(Value::Nil);
        if !matches!(func, Value::Func(_) | Value::Builtin(_)) {
            return Err("setlistener: secondo argomento non è una funzione".into());
        }
        let id = self.tree.add_listener(&path);
        self.listeners
            .push((id, fg_props::normalize(&path), func.clone()));
        // `initial` diverso da 0: la callback parte subito col nodo. Se il nodo
        // non esiste lo si crea — è quello che fa FG, e senza di esso il primo
        // giro passava `nil` a callback come quella di `string.nas`
        // (`n.getBoolValue()`), che morivano subito.
        let initial = args.get(2).and_then(|v| v.to_num_value()).unwrap_or(0.0);
        if initial != 0.0 {
            let id = self.tree.get_or_create(&fg_props::normalize(&path));
            let node = Value::ghost(NODE_TAG, id as u64);
            self.callbacks.push((func, Value::Nil, vec![node]));
        }
        Ok(Value::Num(id as f64))
    }

    fn io_include(&mut self, path: &str) -> bool {
        let Some(p) = self.resolve(path) else {
            log::debug!("Nasal: io.include non trovato: {path}");
            return false;
        };
        match std::fs::read_to_string(&p) {
            Ok(src) => {
                let name = p
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                self.scripts.push((name, src));
                true
            }
            Err(e) => {
                log::warn!("Nasal: io.include {}: {e}", p.display());
                false
            }
        }
    }

    /// Timeout/handle del timer.
    fn timer(&self, id: u64) -> Option<&Timer> {
        self.timers.get(id as usize)
    }

    /// Indice della canvas a cui appartiene un elemento (il suo id è
    /// `<base della canvas> + indice`).
    fn canvas_of(&self, element: usize) -> usize {
        let mut total = 0;
        for (i, canvas) in self.canvases.iter().enumerate() {
            total += canvas.elements.len();
            if element < total {
                return i;
            }
        }
        self.canvases.len().saturating_sub(1)
    }

    fn element_base(&self, canvas: usize) -> u64 {
        self.canvases
            .iter()
            .take(canvas)
            .map(|c| c.elements.len() as u64)
            .sum()
    }

    fn with_element(&mut self, me: &Value, f: impl FnOnce(&mut CanvasElementRecord)) {
        let Some(id) = canvas_id(me) else {
            return;
        };
        let canvas = self.canvas_of(id as usize);
        let base = self.element_base(canvas);
        let Some(canvas) = self.canvases.get_mut(canvas) else {
            return;
        };
        if let Some(el) = canvas.elements.get_mut((id - base) as usize) {
            f(el);
        }
    }

    /// Le superfici Canvas dichiarate dagli script dell'aereo.
    pub fn canvases(&self) -> &[CanvasRecord] {
        &self.canvases
    }

    /// Riga di log con ciò che le Canvas hanno dichiarato (e cosa abbiamo
    /// ignorato): è il dato che servirebbe per disegnarle.
    pub fn canvas_summary(&self) -> String {
        if self.canvases.is_empty() {
            return String::new();
        }
        let elements: usize = self.canvases.iter().map(|c| c.elements.len()).sum();
        let placed: usize = self.canvases.iter().map(|c| c.placements.len()).sum();
        let ignored: Vec<String> = self
            .canvas_ignored
            .iter()
            .map(|(name, count)| format!("{name}×{count}"))
            .collect();
        format!(
            "canvas: {} superfici, {elements} elementi, {placed} oggetti; metodi ignorati: {}",
            self.canvases.len(),
            if ignored.is_empty() {
                "nessuno".to_string()
            } else {
                ignored.join(", ")
            }
        )
    }

    /// Numero di listener registrati (diagnostica).
    pub fn listener_count(&self) -> usize {
        self.listeners.len()
    }

    pub fn timer_count(&self) -> usize {
        self.timers.iter().filter(|t| t.running).count()
    }

    // ------------------------------------------------------------------
    // Callback: cambi di proprietà e timer
    // ------------------------------------------------------------------

    fn queue_listeners(&mut self, changes: Vec<Change>) -> usize {
        let mut n = 0;
        for ch in changes {
            let targets: Vec<Value> = self
                .listeners
                .iter()
                .filter(|(_, path, _)| {
                    // listener su un nodo: si attiva anche per i discendenti
                    ch.path == *path || ch.path.starts_with(&format!("{path}/"))
                })
                .map(|(_, _, f)| f.clone())
                .collect();
            if targets.is_empty() {
                continue;
            }
            let node = match self.tree.get_node(&ch.path) {
                Some(id) => Value::ghost(NODE_TAG, id as u64),
                None => Value::Nil,
            };
            for f in targets {
                self.callbacks.push((f, Value::Nil, vec![node.clone()]));
                n += 1;
            }
        }
        n
    }

    fn queue_due_timers(&mut self, dt: f64) -> usize {
        let mut n = 0;
        for t in self.timers.iter_mut() {
            if t.running {
                t.remaining -= dt;
            }
        }
        let due: Vec<usize> = self
            .timers
            .iter()
            .enumerate()
            .filter(|(_, t)| t.running && t.remaining <= 0.0)
            .map(|(i, _)| i)
            .collect();
        for i in due {
            let (func, single) = (self.timers[i].func.clone(), self.timers[i].single_shot);
            let me = self.timers[i].me.clone();
            if single {
                self.timers[i].running = false;
            } else {
                self.timers[i].remaining += self.timers[i].interval;
                if self.timers[i].remaining <= 0.0 {
                    self.timers[i].remaining = self.timers[i].interval;
                }
            }
            self.callbacks.push((func, me, Vec::new()));
            n += 1;
        }
        n
    }
}

/// Nome statico per una funzione dell'host (gli omonimi sono costanti: il
/// dispatch di `Value::Builtin` usa `&'static str`).
fn static_name(name: &str) -> &'static str {
    const NAMES: &[&str] = &[
        "setprop",
        "getprop",
        "setlistener",
        "removelistener",
        "settimer",
        "maketimer",
        "aircraft",
        "props.Node.new",
        "props.Node.wrap",
        "io.include",
        "io.read_properties",
        "io.write_properties",
        "io.stat",
        "io.readfile",
        "io.writefile",
        "Node.getValue",
        "Node.setValue",
        "Node.setDoubleValue",
        "Node.setIntValue",
        "Node.setBoolValue",
        "Node.setStringValue",
        "Node.getName",
        "Node.getPath",
        "Node.getIndex",
        "Node.getType",
        "Node.getParent",
        "Node.getChild",
        "Node.getChildren",
        "Node.getNode",
        "Node.initNode",
        "Node.removeChild",
        "Node.removeChildren",
        "Node.addChild",
        "Node.getBoolValue",
        "Node.getIntValue",
        "Node.getDoubleValue",
        "Node.getNodeValue",
        "Node.equals",
        "canvas.new",
        "Canvas.addPlacement",
        "Canvas.setColorBackground",
        "Canvas.createGroup",
        "Canvas.createChild",
        "Canvas.getPath",
        "Canvas.update",
        "Canvas.updateNow",
        "Element.createGroup",
        "Element.createChild",
        "Element.setFile",
        "Element.setTranslation",
        "Element.setSize",
        "Element.setScale",
        "Element.setRotation",
        "Element.setText",
        "Element.setFont",
        "Element.setFontSize",
        "Element.setAlignment",
        "Element.setColor",
        "Element.setBackground",
        "Element.setVisible",
        "Element.setFill",
        "Element.setStroke",
        "Element.setTextColor",
        "Element.getPath",
        "Element.update",
        "Canvas.noop",
        "Timer.start",
        "Timer.stop",
        "Timer.restart",
        "Timer.singleShot",
        "Timer.setInterval",
        "Timer.isRunning",
        // livello basso del modulo props (nasal-props.cxx)
        "_globals",
        "_new",
        "_getType",
        "_getName",
        "_getIndex",
        "_getParent",
        "_equals",
        "_getValue",
        "_setValue",
        "_setValues",
        "_setIntValue",
        "_setBoolValue",
        "_toggleBoolValue",
        "_setDoubleValue",
        "_adjustValue",
        "_setChildren",
        "_getChild",
        "_getNode",
        "_getChildren",
        "_addChild",
        "_addChildren",
        "_removeChild",
        "_removeChildren",
        "_removeAllChildren",
        "_getAttribute",
        "_setAttribute",
        "_alias",
        "_unalias",
        "_getAliasTarget",
        "_isNumeric",
        "_isInt",
        "_location",
        // estensioni di NasalSys.cxx
        "logprint",
        "_fgcommand",
        "makesingleshot",
        "_setlistener",
        "addcommand",
        "removecommand",
        "_cmdarg",
        "_interpolate",
        "srand",
        "abort",
        "directory",
        "resolvepath",
        "finddata",
        "md5",
        "systime",
        "maketimestamp",
    ];
    NAMES.iter().find(|n| **n == name).copied().unwrap_or("")
}

/// Funzioni di `mathlib`: nome Nasal → nome del builtin.
const MATH_FNS: &[(&str, &str)] = &[
    ("abs", "math.abs"),
    ("ceil", "math.ceil"),
    ("floor", "math.floor"),
    ("round", "math.round"),
    ("sgn", "math.sgn"),
    ("sqrt", "math.sqrt"),
    ("pow", "math.pow"),
    ("sin", "math.sin"),
    ("cos", "math.cos"),
    ("tan", "math.tan"),
    ("asin", "math.asin"),
    ("acos", "math.acos"),
    ("atan", "math.atan"),
    ("atan2", "math.atan2"),
    ("log", "math.log"),
    ("ln", "math.ln"),
    ("log10", "math.log10"),
    ("log2", "math.log2"),
    ("sinh", "math.sinh"),
    ("cosh", "math.cosh"),
    ("tanh", "math.tanh"),
    ("clamp", "math.clamp"),
    ("fmod", "math.fmod"),
    ("isnan", "math.isnan"),
    ("exp", "math.exp"),
    ("mod", "math.mod"),
    ("min", "math.min"),
    ("max", "math.max"),
    ("clamp", "math.clamp"),
];

/// Modulo `math` (porting di `simgear/nasal/mathlib.c`).
fn math_module() -> Value {
    let mut h = fg_nasal::value::Hash::new();
    for (name, builtin) in MATH_FNS {
        h.set(
            fg_nasal::value::Key::Str(Rc::from(*name)),
            Value::Builtin(builtin),
        );
    }
    for (name, value) in [("pi", std::f64::consts::PI), ("e", std::f64::consts::E)] {
        h.set(fg_nasal::value::Key::Str(Rc::from(name)), Value::Num(value));
    }
    Value::hash(h)
}

/// Valore Nasal → valore di proprietà.
pub fn to_prop(v: &Value) -> PropValue {
    match v {
        Value::Num(n) => PropValue::Float(*n),
        Value::Str(s) => PropValue::String(s.clone()),
        Value::Nil => PropValue::String(Rc::from("")),
        other => PropValue::String(Rc::from(other.to_string().as_str())),
    }
}

/// Valore di proprietà → valore Nasal (bool come 1/0, come in FG).
pub fn from_prop(v: &PropValue) -> Value {
    match v {
        PropValue::Bool(b) => Value::Num(if *b { 1.0 } else { 0.0 }),
        PropValue::Int(i) => Value::Num(*i as f64),
        PropValue::Float(f) => Value::Num(*f),
        PropValue::String(s) => Value::Str(s.clone()),
    }
}

// ---------------------------------------------------------------------------
// Implementazione del trait Host
// ---------------------------------------------------------------------------

impl fg_nasal::Host for FgNasalHost {
    fn into_any(self: Box<Self>) -> Box<dyn std::any::Any> {
        self
    }

    fn call(&mut self, name: &str, me: &Value, args: &[Value]) -> Result<Value, String> {
        // livello basso di `props` (`_globals`, `_setValue`, …): non tutte le
        // funzioni con `_` sono di props (`_setlistener`, `_cmdarg` no)
        if LOWLEVEL_PROPS.contains(&name) {
            if let Some(r) = self.lowlevel(name, args) {
                return r;
            }
        }
        let sarg = |i: usize| -> Option<String> {
            args.get(i)
                .and_then(|v| v.to_str_value())
                .and_then(|v| match v {
                    Value::Str(s) => Some(s.to_string()),
                    _ => None,
                })
        };
        match name {
            // `gui.Dialog.new(id, path)`: registra il dialogo richiesto e
            // restituisce l'oggetto con `open()`/`close()`.
            "gui.Dialog.new" => {
                let id = sarg(0).unwrap_or_default();
                let path = sarg(1).unwrap_or_default();
                self.dialog_current = Some((id.clone(), path.clone()));
                let mut obj = fg_nasal::value::Hash::new();
                for (key, f) in [("open", "gui.Dialog.open"), ("close", "gui.Dialog.close")] {
                    obj.set(fg_nasal::value::Key::Str(Rc::from(key)), Value::Builtin(f));
                }
                Ok(Value::hash(obj))
            }
            "gui.Dialog.open" => {
                if let Some(dialog) = self.dialog_current.clone() {
                    self.dialogs_seen.push(dialog.clone());
                    self.dialogs_open.push(dialog);
                }
                Ok(Value::Num(1.0))
            }
            "gui.Dialog.close" => {
                self.dialogs_open.pop();
                Ok(Value::Num(1.0))
            }
            "setprop" => {
                let (Some(path), Some(value)) = (sarg(0), args.get(1)) else {
                    return Err("setprop(path, value)".into());
                };
                // `setprop(p, nil)` = `clearValue()` (nasal-props.cxx)
                if value.is_nil() {
                    let id = self.tree.get_or_create(&path);
                    self.tree.clear_node_value(id);
                } else {
                    self.tree.set(&path, to_prop(value));
                }
                Ok(Value::Num(1.0))
            }
            "getprop" => {
                let path = sarg(0).ok_or("getprop(path)")?;
                Ok(match self.tree.get(&path) {
                    Some(v) => from_prop(&v),
                    None => Value::Nil,
                })
            }
            "setlistener" => {
                let path = sarg(0).ok_or("setlistener(path, func)")?;
                let func = args.get(1).cloned().unwrap_or(Value::Nil);
                if !matches!(func, Value::Func(_) | Value::Builtin(_)) {
                    return Err("setlistener: secondo argomento non è una funzione".into());
                }
                let id = self.tree.add_listener(&path);
                self.listeners
                    .push((id, fg_props::normalize(&path), func.clone()));
                // `initial` diverso da 0: la callback parte subito col nodo
                let initial = args.get(2).and_then(|v| v.to_num_value()).unwrap_or(0.0);
                if initial != 0.0 {
                    let node = match self.tree.get_node(&path) {
                        Some(n) => Value::ghost(NODE_TAG, n as u64),
                        None => Value::Nil,
                    };
                    self.callbacks.push((func, Value::Nil, vec![node]));
                }
                Ok(Value::Num(id as f64))
            }
            "removelistener" => {
                let Some(id) = args.first().and_then(|v| v.to_num_value()) else {
                    return Err("removelistener(id)".into());
                };
                let ok = self.tree.remove_listener(id as u64);
                self.listeners.retain(|(l, _, _)| *l != id as u64);
                Ok(Value::Num(if ok { 1.0 } else { 0.0 }))
            }
            "settimer" => {
                // `settimer(func, secs)` — parte subito, una sola volta
                let func = args.first().cloned().ok_or("settimer(func, secs)")?;
                let secs = args.get(1).and_then(|v| v.to_num_value()).unwrap_or(0.0);
                self.timers.push(Timer {
                    interval: secs.max(0.0),
                    remaining: secs.max(0.0),
                    func,
                    me: Value::Nil,
                    running: true,
                    single_shot: true,
                });
                Ok(Value::Nil)
            }
            "maketimer" => {
                // `maketimer(secs, func)` oppure `maketimer(secs, self, func)`
                let secs = args.first().and_then(|v| v.to_num_value()).unwrap_or(0.0);
                let (me, func) = match args.get(1) {
                    Some(f) if matches!(f, Value::Func(_) | Value::Builtin(_)) => {
                        (Value::Nil, f.clone())
                    }
                    Some(selfobj) => match args.get(2) {
                        Some(f) if matches!(f, Value::Func(_) | Value::Builtin(_)) => {
                            (selfobj.clone(), f.clone())
                        }
                        _ => return Err("bad function/self arguments to maketimer".into()),
                    },
                    None => return Err("bad function/self arguments to maketimer".into()),
                };
                let id = self.timers.len() as u64;
                self.timers.push(Timer {
                    interval: secs.max(0.0),
                    remaining: secs.max(0.0),
                    func,
                    me,
                    running: false,
                    single_shot: false,
                });
                self.next_timer = id;
                Ok(Value::ghost(TIMER_TAG, id))
            }
            "props.Node.new" => {
                self.detached += 1;
                let path = format!("{}/nodes/new{}", self.log_prefix, self.detached);
                let id = self.tree.get_or_create(&path);
                Ok(Value::ghost(NODE_TAG, id as u64))
            }
            "props.Node.wrap" => match args.first() {
                Some(Value::Ghost(g)) if g.tag == NODE_TAG => Ok(args[0].clone()),
                Some(Value::Str(p)) => {
                    let id = self.tree.get_or_create(p);
                    Ok(Value::ghost(NODE_TAG, id as u64))
                }
                Some(Value::Nil) | None => Ok(Value::Nil),
                Some(other) => Ok(other.clone()),
            },
            "io.include" => {
                let path = sarg(0).ok_or("io.include(path)")?;
                Ok(Value::Num(if self.io_include(&path) { 1.0 } else { 0.0 }))
            }
            "io.read_properties" => {
                let path = sarg(0).ok_or("io.read_properties(path)")?;
                let Some(file) = self.resolve(&path) else {
                    return Err(format!("io.read_properties: file non trovato: {path}"));
                };
                let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
                self.detached += 1;
                let base = format!("{}/read{}", self.log_prefix, self.detached);
                self.tree
                    .load_xml(&text, &base)
                    .map_err(|e| format!("io.read_properties {path}: {e}"))?;
                let id = self
                    .tree
                    .get_node(&base)
                    .ok_or("io.read_properties: albero vuoto")?;
                Ok(Value::ghost(NODE_TAG, id as u64))
            }
            "io.write_properties" => {
                let (Some(path), Some(node)) = (sarg(0), args.get(1)) else {
                    return Err("io.write_properties(path, node)".into());
                };
                let Some(file) = self.resolve(&path) else {
                    return Err(format!(
                        "io.write_properties: percorso non scrivibile: {path}"
                    ));
                };
                let Some(id) = node.ghost_id().map(|g| g.id as u32) else {
                    return Err("io.write_properties: serve un nodo".into());
                };
                let text = write_properties(&self.tree, id);
                std::fs::write(file, text).map_err(|e| e.to_string())?;
                Ok(Value::Num(1.0))
            }
            "io.stat" => {
                let path = sarg(0).ok_or("io.stat(path)")?;
                let Some(file) = self.resolve(&path) else {
                    return Ok(Value::Nil);
                };
                let md = std::fs::metadata(&file).map_err(|e| e.to_string())?;
                // FG: [esiste, tipo(0=file,1=dir), dimensione, mtime, permessi]
                let ty = if md.is_dir() { 1.0 } else { 0.0 };
                Ok(Value::vec(vec![
                    Value::Num(1.0),
                    Value::Num(ty),
                    Value::Num(md.len() as f64),
                    Value::Num(0.0),
                    Value::Num(0.0),
                ]))
            }
            "io.readfile" => {
                let path = sarg(0).ok_or("io.readfile(path)")?;
                let file = self
                    .resolve(&path)
                    .ok_or(format!("file non trovato: {path}"))?;
                let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
                Ok(Value::str(&text))
            }
            "io.writefile" => {
                let (Some(path), Some(data)) = (sarg(0), sarg(1)) else {
                    return Err("io.writefile(path, data)".into());
                };
                let file = self
                    .resolve(&path)
                    .ok_or(format!("percorso non scrivibile: {path}"))?;
                std::fs::write(file, data).map_err(|e| e.to_string())?;
                Ok(Value::Num(1.0))
            }
            // ---------------- nodi di proprietà ----------------
            "Node.getValue" | "Node.getNodeValue" => {
                let id = node_id(me).ok_or("Node.getValue: me non è un nodo")?;
                Ok(match self.tree.get_value(id) {
                    Some(v) => from_prop(v),
                    None => Value::Nil,
                })
            }
            "Node.getBoolValue" => {
                let id = node_id(me).ok_or("Node.getBoolValue")?;
                Ok(Value::Num(if self.bool_of(id) { 1.0 } else { 0.0 }))
            }
            "Node.getIntValue" => {
                let id = node_id(me).ok_or("Node.getIntValue")?;
                Ok(Value::Num(self.f64_of(id) as i64 as f64))
            }
            "Node.getDoubleValue" => {
                let id = node_id(me).ok_or("Node.getDoubleValue")?;
                Ok(Value::Num(self.f64_of(id)))
            }
            "Node.setValue" => {
                let id = node_id(me).ok_or("Node.setValue")?;
                let value = args.first().cloned().unwrap_or(Value::Nil);
                if value.is_nil() {
                    self.tree.clear_node_value(id);
                    return Ok(Value::Num(1.0));
                }
                let ty = sarg(1);
                let v = match ty {
                    Some(t) => to_prop(&value).coerce(&t),
                    None => match self.tree.get_value(id) {
                        // mantiene il tipo del nodo, come SGPropertyNode
                        Some(existing) => to_prop(&value).coerce(existing.type_name()),
                        None => to_prop(&value),
                    },
                };
                self.tree.set_node_value(id, v);
                Ok(Value::Num(1.0))
            }
            "Node.setDoubleValue"
            | "Node.setIntValue"
            | "Node.setBoolValue"
            | "Node.setStringValue" => {
                let id = node_id(me).ok_or(name)?;
                let value = args.first().cloned().unwrap_or(Value::Nil);
                let ty = match name {
                    "Node.setBoolValue" => "BOOL",
                    "Node.setIntValue" => "INT",
                    "Node.setStringValue" => "STRING",
                    _ => "DOUBLE",
                };
                self.tree.set_node_value(id, to_prop(&value).coerce(ty));
                Ok(Value::Num(1.0))
            }
            "Node.getName" => {
                let id = node_id(me).ok_or(name)?;
                Ok(Value::str(&self.tree.node(id).name))
            }
            "Node.getPath" => {
                let id = node_id(me).ok_or(name)?;
                Ok(Value::str(&self.tree.path_of(id)))
            }
            "Node.getIndex" => {
                let id = node_id(me).ok_or(name)?;
                Ok(match self.tree.node(id).index {
                    Some(i) => Value::Num(i as f64),
                    None => Value::Nil,
                })
            }
            "Node.getType" => {
                let id = node_id(me).ok_or(name)?;
                Ok(match self.tree.get_value(id) {
                    Some(v) => Value::str(v.type_name()),
                    None => Value::str("NONE"),
                })
            }
            "Node.getParent" => {
                let id = node_id(me).ok_or(name)?;
                Ok(match self.tree.node(id).parent {
                    Some(p) => Value::ghost(NODE_TAG, p as u64),
                    None => Value::Nil,
                })
            }
            "Node.getChild" | "Node.getNode" => {
                let id = node_id(me).ok_or(name)?;
                let rel = sarg(0).ok_or("Node.getChild(path)")?;
                if let Some(child) = self.find(id, &rel) {
                    return Ok(Value::ghost(NODE_TAG, child as u64));
                }
                // `getNode(path, create)` of FlightGear: with a true second
                // argument the node is **created** and returned. Aircraft scripts
                // rely on it (`props.globals.getNode("…", 1).getValue()`); without
                // it they got `nil.getValue()` and the mechanism died — the G91
                // engine-start sequence among them (C141).
                let create = args.get(1).and_then(Value::truthy).unwrap_or(false);
                if create {
                    let path = self.join(id, &rel);
                    let fresh = self.tree.get_or_create(&path);
                    return Ok(Value::ghost(NODE_TAG, fresh as u64));
                }
                Ok(Value::Nil)
            }
            "Node.getChildren" => {
                let id = node_id(me).ok_or(name)?;
                let filter = sarg(0);
                let list: Vec<Value> = self
                    .tree
                    .children(id, filter.as_deref())
                    .into_iter()
                    .map(|c| Value::ghost(NODE_TAG, c as u64))
                    .collect();
                Ok(Value::vec(list))
            }
            "Node.initNode" => {
                // crea se manca; se c'è già non tocca il valore (semantica FG)
                let id = node_id(me).ok_or(name)?;
                let rel = sarg(0).ok_or("Node.initNode(path, value, type)")?;
                let path = self.join(id, &rel);
                let existing = self.tree.get_node(&path);
                let nid = self.tree.get_or_create(&path);
                if existing.is_none() {
                    if let Some(v) = args.get(1) {
                        let ty = sarg(2);
                        let pv = match ty {
                            Some(t) => to_prop(v).coerce(&t),
                            None => to_prop(v),
                        };
                        self.tree.set_node_value(nid, pv);
                    }
                }
                Ok(Value::ghost(NODE_TAG, nid as u64))
            }
            "Node.addChild" => {
                let id = node_id(me).ok_or(name)?;
                let nm = sarg(0).ok_or("Node.addChild(name)")?;
                let idx = args.get(1).and_then(|v| v.to_num_value());
                let seg = match idx {
                    Some(i) => format!("{nm}[{}]", i as i64),
                    None => nm,
                };
                let path = self.join(id, &seg);
                let nid = self.tree.get_or_create(&path);
                Ok(Value::ghost(NODE_TAG, nid as u64))
            }
            "Node.removeChild" => {
                let id = node_id(me).ok_or(name)?;
                let nm = sarg(0).ok_or("Node.removeChild(name)")?;
                let path = self.join(id, &nm);
                Ok(Value::Num(if self.tree.remove_path(&path) {
                    1.0
                } else {
                    0.0
                }))
            }
            "Node.removeChildren" => {
                let id = node_id(me).ok_or(name)?;
                let nm = sarg(0).ok_or("Node.removeChildren(name)")?;
                let kids: Vec<u32> = self.tree.children(id, Some(&nm)).into_iter().collect();
                for k in kids {
                    let p = self.tree.path_of(k);
                    self.tree.remove_path(&p);
                }
                Ok(Value::Num(1.0))
            }
            "Node.equals" => {
                let a = node_id(me).ok_or(name)?;
                let b = args.first().and_then(node_id);
                Ok(Value::Num(if b == Some(a) { 1.0 } else { 0.0 }))
            }
            // ---------------- canvas ----------------
            "canvas.new" => {
                let name = hash_string(args.first(), "name").unwrap_or_default();
                let size = hash_numbers(args.first(), "size").unwrap_or_default();
                let record = CanvasRecord {
                    name,
                    size: [
                        size.first().copied().unwrap_or(0.0) as u32,
                        size.get(1).copied().unwrap_or(0.0) as u32,
                    ],
                    background: [0.0, 0.0, 0.0, 0.0],
                    placements: Vec::new(),
                    elements: Vec::new(),
                };
                self.canvases.push(record);
                let id = self.canvases.len() as u64 - 1;
                Ok(Value::ghost(CANVAS_TAG, id))
            }
            "Canvas.addPlacement" => {
                let me = me.clone();
                let id = canvas_id(&me).ok_or(name)? as usize;
                if let Some(node) = hash_string(args.first(), "node")
                    && let Some(canvas) = self.canvases.get_mut(id)
                    && !canvas.placements.contains(&node)
                {
                    canvas.placements.push(node);
                }
                Ok(me)
            }
            "Canvas.setColorBackground" => {
                let me = me.clone();
                let id = canvas_id(&me).ok_or(name)? as usize;
                let n = |i: usize| args.get(i).and_then(|v| v.to_num_value()).unwrap_or(0.0) as f32;
                if let Some(canvas) = self.canvases.get_mut(id) {
                    canvas.background = [n(0), n(1), n(2), n(3)];
                }
                Ok(me)
            }
            "Canvas.createGroup"
            | "Canvas.createChild"
            | "Element.createGroup"
            | "Element.createChild" => {
                let id = canvas_id(me).ok_or(name)? as usize;
                let canvas_index = self.canvas_of(id);
                let kind = if name.ends_with("createChild") {
                    sarg(0).unwrap_or_else(|| "group".into())
                } else {
                    "group".into()
                };
                let parent = if name.starts_with("Element.")
                    || me.ghost_id().map(|g| g.tag) == Some(ELEMENT_TAG)
                {
                    Some((id as u64 - self.element_base(canvas_index)) as usize)
                } else {
                    None
                };
                let Some(canvas) = self.canvases.get_mut(canvas_index) else {
                    return Ok(Value::Nil);
                };
                canvas.elements.push(CanvasElementRecord {
                    kind,
                    parent,
                    visible: true,
                    ..CanvasElementRecord::default()
                });
                let index = canvas.elements.len() as u64 - 1;
                Ok(Value::ghost(
                    ELEMENT_TAG,
                    self.element_base(canvas_index) + index,
                ))
            }
            // I setter restituiscono l'elemento: gli script dell'aereo li
            // incatenano (`createChild("image").setFile(…).setTranslation(…)`).
            "Element.setFile" => {
                self.with_element(me, |el| el.file = sarg(0));
                Ok(me.clone())
            }
            "Element.setText" => {
                self.with_element(me, |el| el.text = sarg(0).unwrap_or_default());
                Ok(me.clone())
            }
            "Element.setTranslation" => {
                let n = |i: usize| args.get(i).and_then(|v| v.to_num_value()).unwrap_or(0.0) as f32;
                self.with_element(me, |el| el.translation = [n(0), n(1)]);
                Ok(me.clone())
            }
            "Element.setSize" => {
                let n = |i: usize| args.get(i).and_then(|v| v.to_num_value()).unwrap_or(0.0) as f32;
                self.with_element(me, |el| el.size = [n(0), n(1)]);
                Ok(me.clone())
            }
            "Element.setScale" => {
                let n = |i: usize| args.get(i).and_then(|v| v.to_num_value()).unwrap_or(1.0) as f32;
                self.with_element(me, |el| el.scale = [n(0), n(1)]);
                Ok(me.clone())
            }
            "Element.setVisible" => {
                let on = args.first().and_then(|v| v.truthy()).unwrap_or(false);
                self.with_element(me, |el| el.visible = on);
                Ok(me.clone())
            }
            "Element.getPath" => {
                let id = canvas_id(me).ok_or(name)?;
                Ok(Value::Str(Rc::from(format!("/canvas/{id}").as_str())))
            }
            "Canvas.update" | "Canvas.updateNow" | "Element.update" => Ok(Value::Nil),
            // Un metodo che non conosciamo: no-op, ma **registrato** (il nome è
            // stato annotato in `member()`), così il limite resta visibile.
            "Canvas.noop" => Ok(me.clone()),
            // ---------------- timer ----------------
            "Timer.start" => {
                let id = timer_id(me).ok_or("Timer.start")?;
                if let Some(t) = self.timers.get_mut(id as usize) {
                    t.running = true;
                    t.remaining = t.interval;
                }
                Ok(Value::Nil)
            }
            "Timer.stop" => {
                let id = timer_id(me).ok_or("Timer.stop")?;
                if let Some(t) = self.timers.get_mut(id as usize) {
                    t.running = false;
                }
                Ok(Value::Nil)
            }
            "Timer.restart" => {
                let id = timer_id(me).ok_or("Timer.restart")?;
                if let Some(t) = self.timers.get_mut(id as usize) {
                    t.remaining = t.interval;
                    t.running = true;
                }
                Ok(Value::Nil)
            }
            "Timer.singleShot" => {
                let id = timer_id(me).ok_or("Timer.singleShot")?;
                if let Some(t) = self.timers.get_mut(id as usize) {
                    t.single_shot =
                        args.first().and_then(|v| v.to_num_value()).unwrap_or(1.0) != 0.0;
                }
                Ok(Value::Nil)
            }
            "Timer.setInterval" => {
                let id = timer_id(me).ok_or("Timer.setInterval")?;
                let secs = args.first().and_then(|v| v.to_num_value()).unwrap_or(0.0);
                if let Some(t) = self.timers.get_mut(id as usize) {
                    t.interval = secs.max(0.001);
                }
                Ok(Value::Nil)
            }
            "Timer.isRunning" => {
                let id = timer_id(me).ok_or("Timer.isRunning")?;
                Ok(Value::Num(
                    if self.timer(id).map(|t| t.running).unwrap_or(false) {
                        1.0
                    } else {
                        0.0
                    },
                ))
            }
            "aircraft" => Ok(Value::Nil),
            // ------------- estensioni di NasalSys.cxx -------------
            "logprint" => {
                // `logprint(priorità, …)`: il primo argomento è il livello di log
                let mut line = String::new();
                for a in args.iter().skip(1) {
                    if let Some(v) = a.to_str_value() {
                        line.push_str(v.as_str().unwrap_or(""));
                    }
                }
                log::debug!("Nasal: {line}");
                Ok(Value::Num(line.len() as f64))
            }
            "_setlistener" => self.add_listener_from_nasal(args),
            "makesingleshot" => {
                let secs = args.first().and_then(|v| v.to_num_value()).unwrap_or(0.0);
                let (me, func) = match args.get(1) {
                    Some(f) if matches!(f, Value::Func(_) | Value::Builtin(_)) => {
                        (Value::Nil, f.clone())
                    }
                    Some(selfobj) => (selfobj.clone(), args.get(2).cloned().unwrap_or(Value::Nil)),
                    None => return Err("bad function/self arguments to makesingleshot".into()),
                };
                let id = self.timers.len() as u64;
                self.timers.push(Timer {
                    interval: secs.max(0.0),
                    remaining: secs.max(0.0),
                    func,
                    me,
                    running: true,
                    single_shot: true,
                });
                Ok(Value::ghost(TIMER_TAG, id))
            }
            "systime" => Ok(Value::Num(self.clock)),
            "srand" => Ok(Value::Nil),
            "abort" => Err("abort()".into()),
            "_fgcommand" | "addcommand" | "removecommand" | "_cmdarg" | "_interpolate" => {
                Ok(Value::Nil)
            }
            "resolvepath" => match sarg(0).and_then(|p| self.resolve(&p)) {
                Some(p) => Ok(Value::str(&p.display().to_string())),
                None => Ok(Value::Nil),
            },
            "finddata" => match self.search.first() {
                Some(p) => Ok(Value::str(&p.display().to_string())),
                None => Ok(Value::Nil),
            },
            "directory" => {
                let path = sarg(0).unwrap_or_default();
                let dir = self
                    .resolve(&path)
                    .or_else(|| self.search.first().map(|b| b.join(&path)));
                let mut out = Vec::new();
                if let Some(dir) = dir {
                    if let Ok(rd) = std::fs::read_dir(dir) {
                        for e in rd.flatten() {
                            out.push(Value::str(&e.file_name().to_string_lossy()));
                        }
                    }
                }
                Ok(Value::vec(out))
            }
            "md5" => Ok(Value::str("00000000000000000000000000000000")),
            "maketimestamp" => Ok(Value::Nil),
            // ---------------- math ----------------
            math if math.starts_with("math.") => Ok(math_call(math, args)),
            other => Err(format!("funzione Nasal non legata: {other}")),
        }
    }

    fn member(&mut self, ghost: fg_nasal::value::GhostId, name: &str) -> Option<Value> {
        // proprietà (letto/scritte) dei timer, come il cppbind di TimerObj
        if ghost.tag == TIMER_TAG {
            let t = self.timers.get(ghost.id as usize)?;
            match name {
                "singleShot" => return Some(Value::Num(if t.single_shot { 1.0 } else { 0.0 })),
                "isRunning" => return Some(Value::Num(if t.running { 1.0 } else { 0.0 })),
                "simulatedTime" => return Some(Value::Num(0.0)),
                _ => {}
            }
        }
        // Canvas ed elementi: ogni metodo documentato ha il suo builtin, e uno
        // che non conosciamo diventa un no-op **registrato** (l'aereo va avanti,
        // il limite resta scritto nel log invece di fermare gli script).
        let full = match ghost.tag {
            NODE_TAG => format!("Node.{name}"),
            TIMER_TAG => format!("Timer.{name}"),
            CANVAS_TAG | ELEMENT_TAG => {
                let prefix = if ghost.tag == CANVAS_TAG {
                    "Canvas"
                } else {
                    "Element"
                };
                let known = static_name(&format!("{prefix}.{name}"));
                if known.is_empty() {
                    let key = format!("{prefix}.{name}");
                    *self.canvas_ignored.entry(key).or_insert(0) += 1;
                    return Some(Value::Builtin("Canvas.noop"));
                }
                format!("{prefix}.{name}")
            }
            _ => return None,
        };
        let s = static_name(&full);
        if s.is_empty() {
            None
        } else {
            Some(Value::Builtin(s))
        }
    }

    fn set_member(&mut self, ghost: fg_nasal::value::GhostId, name: &str, value: &Value) -> bool {
        // Canvas ed elementi accettano le proprietà che gli script assegnano
        // (`c.name = "…"`, `el.size = …`): quelle che ci servono le registriamo,
        // le altre sono presentazione (le disegneremo quando ci sarà il
        // rasterizzatore) e non devono far fallire lo script.
        if ghost.tag == CANVAS_TAG || ghost.tag == ELEMENT_TAG {
            if ghost.tag == CANVAS_TAG
                && name == "name"
                && let Some(text) = value.to_str_value()
                && let Value::Str(text) = text
                && let Some(canvas) = self.canvases.get_mut(ghost.id as usize)
            {
                canvas.name = text.to_string();
            }
            return true;
        }
        if ghost.tag != TIMER_TAG {
            return false;
        }
        let Some(t) = self.timers.get_mut(ghost.id as usize) else {
            return false;
        };
        let n = value.to_num_value().unwrap_or(0.0);
        match name {
            "singleShot" => t.single_shot = n != 0.0,
            // in FG cambiare il tipo di un timer in corsa è ignorato
            "simulatedTime" => {}
            "interval" => t.interval = n.max(0.001),
            _ => return false,
        }
        true
    }

    fn tick(&mut self, dt: f64) -> Result<usize, String> {
        self.clock += dt;
        // What the scripts wrote is offered to the FDM as a command; what the
        // renderer mirrored in is not (it would bounce back), but both wake the
        // listeners.
        let mut changes = self.tree.drain_changes();
        self.written
            .extend(changes.iter().map(|c| (c.path.clone(), c.value.clone())));
        changes.extend(std::mem::take(&mut self.external_changes));
        let mut n = self.queue_listeners(changes);
        n += self.queue_due_timers(dt);
        Ok(n)
    }

    fn take_callbacks(&mut self) -> Vec<(Value, Value, Vec<Value>)> {
        std::mem::take(&mut self.callbacks)
    }

    fn take_scripts(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.scripts)
    }
}

impl FgNasalHost {
    pub(crate) fn find(&self, me: u32, rel: &str) -> Option<u32> {
        self.tree.get_node(&self.join(me, rel))
    }

    /// Percorso assoluto di `rel` rispetto al nodo `me`.
    pub(crate) fn join(&self, me: u32, rel: &str) -> String {
        if rel.starts_with('/') {
            fg_props::normalize(rel)
        } else {
            let base = self.tree.path_of(me);
            format!("{}/{}", base.trim_end_matches('/'), rel)
        }
    }

    pub(crate) fn bool_of(&self, id: u32) -> bool {
        self.tree
            .get_value(id)
            .map(|v| v.as_bool())
            .unwrap_or(false)
    }

    pub(crate) fn f64_of(&self, id: u32) -> f64 {
        self.tree.get_value(id).map(|v| v.as_f64()).unwrap_or(0.0)
    }
}

fn node_id(v: &Value) -> Option<u32> {
    match v.ghost_id() {
        Some(g) if g.tag == NODE_TAG => Some(g.id as u32),
        _ => None,
    }
}

fn canvas_id(v: &Value) -> Option<u64> {
    match v.ghost_id() {
        Some(g) if g.tag == CANVAS_TAG || g.tag == ELEMENT_TAG => Some(g.id),
        _ => None,
    }
}

/// Campo numerico di un hash passato come argomento (`{"size": [512, 512]}`).
fn hash_numbers(arg: Option<&Value>, key: &str) -> Option<Vec<f64>> {
    let Value::Hash(h) = arg? else {
        return None;
    };
    let h = h.borrow();
    let value = h.get(&fg_nasal::value::Key::Str(Rc::from(key)))?;
    Some(match value {
        Value::Vec(items) => items
            .borrow()
            .iter()
            .filter_map(|v| v.to_num_value())
            .collect(),
        other => other.to_num_value().into_iter().collect(),
    })
}

/// Campo stringa di un hash passato come argomento (`{"node": "…"}`).
fn hash_string(arg: Option<&Value>, key: &str) -> Option<String> {
    let Value::Hash(h) = arg? else {
        return None;
    };
    let h = h.borrow();
    match h.get(&fg_nasal::value::Key::Str(Rc::from(key)))? {
        Value::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

fn timer_id(v: &Value) -> Option<u64> {
    match v.ghost_id() {
        Some(g) if g.tag == TIMER_TAG => Some(g.id),
        _ => None,
    }
}

/// Porting di `mathlib.c` (le funzioni con nome `num_*`).
fn math_call(name: &str, args: &[Value]) -> Value {
    let n = |i: usize| args.get(i).and_then(|v| v.to_num_value()).unwrap_or(0.0);
    let r = match name {
        "math.abs" => n(0).abs(),
        "math.ceil" => n(0).ceil(),
        "math.floor" => n(0).floor(),
        "math.round" => {
            // Nasal: round() arrotonda via floor(x + 0.5)
            (n(0) + 0.5).floor()
        }
        "math.sgn" => {
            if n(0) > 0.0 {
                1.0
            } else if n(0) < 0.0 {
                -1.0
            } else {
                0.0
            }
        }
        "math.sqrt" => n(0).sqrt(),
        "math.pow" => n(0).powf(n(1)),
        "math.sin" => n(0).to_radians().sin(),
        "math.cos" => n(0).to_radians().cos(),
        "math.tan" => n(0).to_radians().tan(),
        "math.asin" => n(0).asin().to_degrees(),
        "math.acos" => n(0).acos().to_degrees(),
        "math.atan" => n(0).atan().to_degrees(),
        "math.atan2" => n(0).atan2(n(1)).to_degrees(),
        "math.log" | "math.ln" => n(0).ln(),
        "math.log10" => n(0).log10(),
        "math.log2" => n(0).log2(),
        "math.sinh" => n(0).sinh(),
        "math.cosh" => n(0).cosh(),
        "math.tanh" => n(0).tanh(),
        "math.clamp" => n(0).clamp(n(1).min(n(2)), n(2).max(n(1))),
        // Nasal's math.mod è fmod (segno del dividendo); `fmod` è l'alias di FG
        "math.fmod" => n(0) % n(1),
        "math.isnan" => {
            if n(0).is_nan() {
                1.0
            } else {
                0.0
            }
        }
        "math.exp" => n(0).exp(),
        "math.mod" => {
            let (a, b) = (n(0), n(1));
            if b == 0.0 {
                0.0
            } else {
                a - b * (a / b).floor()
            }
        }
        "math.min" => n(0).min(n(1)),
        "math.max" => n(0).max(n(1)),
        _ => return Value::Nil,
    };
    Value::Num(r)
}

/// `fg_props::PropValue` → il valore usato dal livello animazioni.
fn to_scene_value(v: &PropValue) -> fg_scene::props::PropValue {
    match v {
        PropValue::Bool(b) => fg_scene::props::PropValue::Bool(*b),
        PropValue::Int(i) => fg_scene::props::PropValue::Number(*i as f64),
        PropValue::Float(f) => fg_scene::props::PropValue::Number(*f),
        PropValue::String(s) => fg_scene::props::PropValue::Text(s.to_string()),
    }
}

/// Serializza un sottoalbero in `<PropertyList>` (per `io.write_properties`).
pub fn write_properties(tree: &Tree, id: u32) -> String {
    let mut out = String::from("<?xml version=\"1.0\"?>\n<PropertyList>\n");
    for child in tree.children(id, None) {
        write_node(tree, child, 1, &mut out);
    }
    out.push_str("</PropertyList>\n");
    out
}

fn write_node(tree: &Tree, id: u32, depth: usize, out: &mut String) {
    let node = tree.node(id);
    let pad = "  ".repeat(depth);
    let name = match node.index {
        Some(i) => format!("{}{} n=\"{i}\"", node.name, ""),
        None => node.name.clone(),
    };
    match (&node.value, node.children.is_empty()) {
        (Some(v), true) => {
            out.push_str(&format!(
                "{pad}<{name}>{}</{n}>\n",
                v.as_string(),
                n = node.name
            ));
        }
        _ => {
            out.push_str(&format!("{pad}<{name}>\n"));
            for c in &node.children {
                write_node(tree, *c, depth + 1, out);
            }
            out.push_str(&format!("{pad}</{}>\n", node.name));
        }
    }
}

// ---------------------------------------------------------------------------
// Runtime: interprete + host + caricamento dei file dell'aereo
// ---------------------------------------------------------------------------

/// Risolve gli `include=` dei file di proprietà (`Aircraft/<nome>/…` o
/// relativi alla radice dell'aereo).
struct FileIncludes {
    search: Vec<PathBuf>,
}

impl fg_props::IncludeResolver for FileIncludes {
    fn include(&mut self, path: &str) -> Option<String> {
        for base in &self.search {
            let rel = path
                .strip_prefix("Aircraft/")
                .and_then(|r| r.split_once('/'));
            let candidates: Vec<PathBuf> = match rel {
                Some((_, tail)) => vec![base.join(tail), base.join(path)],
                None => vec![base.join(path)],
            };
            for c in candidates {
                if c.is_file() {
                    if let Ok(t) = std::fs::read_to_string(&c) {
                        return Some(t);
                    }
                }
            }
        }
        None
    }
}

/// Interprete Nasal con i binding di FG e la radice dell'aereo.
pub struct NasalRuntime {
    pub it: Interp,
    /// cartelle di ricerca per `io.include`/`include=`
    pub search: Vec<PathBuf>,
    /// statistiche utili ai log
    pub scripts_run: usize,
    pub errors: Vec<String>,
    /// Errori di callback già segnalati: un timer che fallisce 60 volte al
    /// secondo non deve riempire il log, ma **deve** comparire la prima volta.
    reported: std::collections::HashSet<String>,
}

impl NasalRuntime {
    /// Crea il runtime e vi installa l'host.
    pub fn new(search: Vec<PathBuf>) -> Self {
        let mut host = FgNasalHost::new();
        host.search = search.clone();
        let mut it = Interp::new();
        host.install(&mut it);
        it.set_host(Box::new(host));
        let mut rt = NasalRuntime {
            it,
            search,
            scripts_run: 0,
            errors: Vec::new(),
            reported: std::collections::HashSet::new(),
        };
        rt.load_global_library();
        rt
    }

    /// Runs FG's global Nasal library (see [`GLOBAL_LIBRARY`]).
    ///
    /// Each file is loaded **as a module**, the way `FGNasalSys::loadModule`
    /// does: its variables become the members of `globals.<stem>`, which is what
    /// makes `string.trim` and `geo.Coord` exist for the aircraft's scripts.
    /// Errors are recorded like any other script's — a broken library must be
    /// visible, not silent.
    fn load_global_library(&mut self) {
        for file in GLOBAL_LIBRARY {
            let label = format!("Nasal/{}", file.name);
            match file.module {
                Some(module) => {
                    if let Err(e) = self.it.run_module(file.src, &label, module) {
                        self.errors.push(format!("{label}: {e:?}"));
                    }
                }
                None => {
                    if let Err(e) = self.it.run_global(file.src, &label) {
                        self.errors.push(format!("{label}: {e:?}"));
                    }
                }
            }
        }
    }

    /// Runtime con i default del `-set.xml` già caricati nell'albero.
    pub fn with_set_file(set_file: &Path, search: Vec<PathBuf>) -> Option<Self> {
        let mut rt = NasalRuntime::new(search.clone());
        if let Err(e) =
            rt.with_host(|_, host| load_aircraft_defaults(&mut host.tree, set_file, &search))
        {
            log::warn!("property defaults {}: {e}", set_file.display());
            return None;
        }
        Some(rt)
    }

    /// Esegue gli script `<nasal>` dichiarati nel set-file. Ritorna
    /// `(eseguiti, errori)`.
    pub fn run_aircraft_scripts(&mut self, set_file: &Path) -> (usize, usize) {
        let scripts = nasal_scripts(set_file, &self.search);
        let before = self.scripts_run;
        for s in scripts {
            match s {
                NasalScript::File(p) => {
                    self.run_file(&p);
                }
                NasalScript::Inline(src) => {
                    // Which inline block is this? Its label alone ("<set-script>")
                    // leaves no trace of where a callback came from.
                    log::debug!(
                        "Nasal inline ({} righe) da: {}",
                        src.lines().count(),
                        src.lines().next().unwrap_or("")
                    );
                    self.run_source(&src, "<set-script>")
                }
            }
        }
        // primo giro del gestore eventi (timer a 0, listener iniziali)
        self.pump(0.0);
        let canvases = self.canvas_summary();
        if !canvases.is_empty() {
            log::info!("{canvases}");
        }
        (self.scripts_run - before, self.errors.len())
    }

    /// Carica i moduli Nasal "core" di `fgdata` nell'ordine di
    /// `Nasal/loadpriority.xml` (props, globals, math, string, io, std,
    /// debug, modules, …), come fa `FGNasalSys::init`.
    ///
    /// Sono **script Nasal veri**, non stub: `std`, `io`, `modules`, `debug`
    /// sono implementati in fgdata e li esegue l'interprete Rust. Ritorna
    /// `(eseguiti, errori, primi errori)`.
    pub fn load_core(&mut self, fgdata: &Path) -> (usize, usize, Vec<String>) {
        let nasal_dir = fgdata.join("Nasal");
        let mut files: Vec<String> = Vec::new();
        if let Ok(text) = std::fs::read_to_string(nasal_dir.join("loadpriority.xml")) {
            if let Ok(doc) = roxmltree::Document::parse(&text) {
                for el in doc
                    .descendants()
                    .filter(|n| n.is_element() && n.has_tag_name("file"))
                {
                    if let Some(t) = el.text().map(str::trim).filter(|t| !t.is_empty()) {
                        files.push(t.to_string());
                    }
                }
            }
        }
        let before_errors = self.errors.len();
        let before_ok = self.scripts_run;
        // fgdata entra fra le cartelle di ricerca (io.include "Nasal/…")
        self.search.insert(0, fgdata.to_path_buf());
        self.with_host(|_, host| host.search.insert(0, fgdata.to_path_buf()));
        for name in &files {
            let path = nasal_dir.join(name);
            let Ok(src) = std::fs::read_to_string(&path) else {
                continue;
            };
            let module = name.trim_end_matches(".nas");
            self.run_module(&src, name, module);
        }
        let first = self.errors[before_errors..]
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>();
        (
            self.scripts_run - before_ok,
            self.errors.len() - before_errors,
            first,
        )
    }

    /// Lavora sull'albero **del runtime** (è quello che vedono i listener
    /// Nasal: un comando di menù deve passare di qui, non da una copia).
    pub fn tree_mut<R>(&mut self, f: impl FnOnce(&mut Tree) -> R) -> R {
        self.with_host(|_, host| f(&mut host.tree))
    }

    /// Esegue i callback in coda (listener/timer) come fa il loop di FG.
    pub fn pump_listeners(&mut self) -> usize {
        self.pump(0.0)
    }

    /// Dialoghi che gli script dell'aereo hanno chiesto di aprire (e che il
    /// chiamante deve mostrare): `(id, path)` come in `gui.Dialog.new`.
    pub fn take_pending_dialogs(&mut self) -> Vec<(String, String)> {
        self.with_host(|_, host| std::mem::take(&mut host.dialogs_seen))
    }

    /// Dialoghi ancora aperti nell'ultimo stato (dopo `close()` spariscono).
    pub fn open_dialogs(&mut self) -> Vec<(String, String)> {
        self.with_host(|_, host| host.dialogs_open.clone())
    }

    /// Butta i cambi in coda nell'albero degli script **senza** consumarli come
    /// comandi.
    ///
    /// Lo specchio scena→script non passa più di qui: le sue scritture finiscono
    /// in `external_changes` (svegliano i listener, non diventano comandi), e
    /// questo drena solo ciò che resta in coda da altre scritture.
    pub fn discard_pending_changes(&mut self) {
        self.with_host(|_, host| {
            host.tree.drain_changes();
        });
    }

    /// I cambi dell'ultimo giro (o dall'ultimo `take_written`): chi li consuma
    /// può rimandare all'FDM quelli che sono comandi.
    pub fn take_written(&mut self) -> Vec<(String, fg_props::PropValue)> {
        self.with_host(|_, host| {
            // Le scritture fatte dalle callback (timer, listener) avvengono
            // **dopo** l'ultimo `tick`: la coda va svuotata qui, altrimenti si
            // vedrebbe solo ciò che è stato scritto prima delle callback.
            host.written.extend(
                host.tree
                    .drain_changes()
                    .into_iter()
                    .map(|c| (c.path, c.value)),
            );
            std::mem::take(&mut host.written)
        })
    }

    /// Listener e timer armati: è la prima domanda quando la regia di un aereo
    /// non parte ("i suoi `setlistener` sono stati registrati?").
    pub fn listener_count(&mut self) -> usize {
        self.with_host(|_, host| host.listener_count())
    }

    pub fn timer_count(&mut self) -> usize {
        self.with_host(|_, host| host.timer_count())
    }

    /// Superfici Canvas dichiarate dagli script (dato, vedi [`CanvasRecord`]).
    pub fn canvases(&mut self) -> Vec<CanvasRecord> {
        self.with_host(|_, host| host.canvases.clone())
    }

    /// Riga di log con ciò che le Canvas hanno dichiarato.
    pub fn canvas_summary(&mut self) -> String {
        self.with_host(|_, host| host.canvas_summary())
    }

    /// Copia dell'albero delle proprietà (per chi vuole lo stato senza
    /// tenere vivo il runtime).
    pub fn tree_clone(&mut self) -> fg_props::Tree {
        self.with_host(|_, host| host.tree.clone())
    }

    /// Numero di nodi con valore nell'albero delle proprietà.
    pub fn property_count(&mut self) -> usize {
        self.with_host(|_, host| host.tree.flatten().len())
    }

    /// Lavora sull'host (che vive dentro l'interprete): l'interprete viene
    /// "prestato" insieme all'host.
    pub fn with_host<R>(&mut self, f: impl FnOnce(&mut Interp, &mut FgNasalHost) -> R) -> R {
        let boxed = self.it.take_host().expect("host FG installato").into_any();
        let mut host = boxed.downcast::<FgNasalHost>().expect("host FG installato");
        let r = f(&mut self.it, &mut host);
        self.it.put_host(host);
        r
    }

    /// Esegue uno script **come modulo** (`globals.<nome>` = sue variabili).
    pub fn run_module(&mut self, src: &str, name: &str, module: &str) {
        if let Err(e) = self.it.run_module(src, name, module) {
            let msg = e.render();
            log::debug!("Nasal modulo {name}: {msg}");
            self.errors.push(msg);
        } else {
            self.scripts_run += 1;
        }
        self.drain_includes();
    }

    /// Esegue uno script e poi gli eventuali `io.include` che ha accodato.
    pub fn run_source(&mut self, src: &str, name: &str) {
        if let Err(e) = self.it.run_source(src, name, Vec::new()) {
            let msg = e.render();
            log::debug!("Nasal {name}: {msg}");
            self.errors.push(msg);
        } else {
            self.scripts_run += 1;
        }
        self.drain_includes();
    }

    /// Esegue un file (risolto nella radice dell'aereo).
    pub fn run_file(&mut self, path: &str) -> bool {
        let Some(file) = self.resolve(path) else {
            log::debug!("Nasal: file non trovato: {path}");
            return false;
        };
        let Ok(src) = std::fs::read_to_string(&file) else {
            return false;
        };
        // Uno script che il renderer implementa in Rust non si carica: due
        // automazioni sulla stessa camera si combatterebbero (vedi
        // `assets/overlay/skip-scripts.txt`).
        if let Some(root) = self.search.first() {
            let aircraft = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel = file
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if skipped_script(&aircraft, &rel) {
                log::info!(
                    "overlay: {} non caricato (il renderer lo implementa in Rust)",
                    file.display()
                );
                return true;
            }
        }
        // Overlay dei dati dell'aereo (vedi `assets/overlay/`): l'originale non
        // si tocca, ma il problema non resta nascosto — ogni regola che scatta
        // finisce nel log.
        let (src, hits) = if let Some(root) = self.search.first() {
            let aircraft = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel = file
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            apply_overlays(&src, &aircraft, &rel)
        } else {
            (src, 0)
        };
        if hits > 0 {
            log::info!(
                "overlay: {} ({hits} correzioni ai dati dell'aereo)",
                file.display()
            );
        }
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        self.run_source(&src, &name);
        true
    }

    fn resolve(&self, path: &str) -> Option<PathBuf> {
        let p = Path::new(path);
        if p.is_absolute() && p.is_file() {
            return Some(p.to_path_buf());
        }
        let rel = path
            .strip_prefix("Aircraft/")
            .and_then(|r| r.split_once('/'));
        for base in &self.search {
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

    /// Esegue gli script rimasti in coda (retrocompatibilità: `io.include` ora
    /// è sincrono dentro `call_app`).
    fn drain_includes(&mut self) {
        for _ in 0..64 {
            let queued = self.with_host(|_, host| std::mem::take(&mut host.scripts));
            if queued.is_empty() {
                return;
            }
            for (name, src) in queued {
                if let Err(e) = self.it.run_source(&src, &name, Vec::new()) {
                    let msg = e.render();
                    log::debug!("Nasal include {name}: {msg}");
                    self.errors.push(msg);
                } else {
                    self.scripts_run += 1;
                }
            }
        }
    }

    /// Fa avanzare il tempo (`dt` secondi): timer e listener.
    pub fn pump(&mut self, dt: f64) -> usize {
        let fired = self.it.pump(dt).unwrap_or(0);
        // A listener or a timer that fails used to be swallowed here by
        // `unwrap_or(0)`, and it used to cancel the *other* callbacks of the same
        // turn: the aircraft's mechanism simply stopped, with nothing in the log.
        // That is how the G91 engine-start sequence died (C141).
        for text in self.it.take_callback_errors() {
            if self.reported.insert(text.clone()) {
                log::warn!("Nasal: callback fallita: {text}");
            }
        }
        fired
    }

    /// Versa nell'albero degli script i valori che possiede un'altra sorgente
    /// (l'FDM): `getprop()` in un listener deve vedere lo stato **vivo**, ed è
    /// così che `setlistener("/fdm/jsbsim/…")` reagisce come in FG.
    pub fn set_props(&mut self, tree: &fg_props::Tree, prefix: &str) {
        let pairs: Vec<(String, fg_props::PropValue)> = {
            let Some(root) = tree.get_node(prefix.trim_end_matches('/')) else {
                return;
            };
            let mut out = Vec::new();
            let mut stack = vec![root];
            while let Some(id) = stack.pop() {
                out.extend(
                    tree.node(id)
                        .value
                        .clone()
                        .map(|value| (tree.path_of(id), value)),
                );
                stack.extend(tree.node(id).children.iter().copied());
            }
            out
        };
        if pairs.is_empty() {
            return;
        }
        self.with_host(|_, host| {
            for (path, value) in pairs {
                host.tree.set(&path, value);
            }
        });
    }

    /// Mirror of the FG-side subtrees ([`SCRIPT_ROOTS`]) into the script tree.
    ///
    /// One walk of the scene tree, so the scripts read what the renderer (and the
    /// FDM) have *now*: `getprop` of a live property returns its value instead of
    /// `nil`, which is what used to stop entire mechanisms with
    /// "nil used in numeric context".
    pub fn sync_from_tree(&mut self, tree: &fg_props::Tree, prefixes: &[&str]) -> usize {
        let mut pairs: Vec<(String, fg_props::PropValue)> = Vec::new();
        let mut stack = vec![tree.root()];
        while let Some(id) = stack.pop() {
            let node = tree.node(id);
            stack.extend(node.children.iter().copied());
            if node.value.is_none() && node.children.is_empty() {
                continue;
            }
            let path = tree.path_of(id);
            if !prefixes
                .iter()
                .any(|p| path.starts_with(p) && path.as_bytes().get(p.len()) == Some(&b'/'))
            {
                continue;
            }
            if let Some(value) = node.value.clone() {
                pairs.push((path, value));
            }
        }
        let count = pairs.len();
        if count == 0 {
            return 0;
        }
        self.with_host(|_, host| {
            // Whatever was already queued is a script's own write: keep it as a
            // command. The mirror's writes are queued separately so they do not
            // become commands on the way back (C155).
            let own = host.tree.drain_changes();
            host.written
                .extend(own.into_iter().map(|c| (c.path, c.value)));
            for (path, value) in pairs {
                host.tree.set(&path, value);
            }
            host.external_changes.extend(host.tree.drain_changes());
        });
        count
    }

    /// Proprietà corrente come mappa piatta (adattatore per `fg-scene`).
    pub fn prop_map(&mut self) -> fg_scene::props::PropMap {
        let flat = self.with_host(|_, host| host.tree.flatten());
        let mut out = fg_scene::props::PropMap::new();
        for (path, v) in flat {
            out.insert(path, to_scene_value(&v));
        }
        out
    }
}

// ---------------------------------------------------------------------------
// File `-set.xml` dell'aereo: default delle proprietà e script di avvio
// ---------------------------------------------------------------------------

/// The FG-side subtrees aircraft data actually reads.
///
/// In FlightGear there is **one** property tree and every script sees all of it.
/// Here the scene tree belongs to the renderer and the scripts live in their own
/// copy, so before pumping we mirror these subtrees: `getprop("/systems/…")`,
/// `/position/…`, `/rendering/…` and company must return the live value, not
/// `nil`. The list is deliberately **not** "all of FG's tree": it is what the
/// aircraft's data reads (the same roots the FDM seed uses), because this
/// renderer is a rewrite and only what is needed gets built.
pub const SCRIPT_ROOTS: &[&str] = &[
    "/sim",
    "/fdm",
    "/controls",
    "/engines",
    "/systems",
    "/gear",
    "/hydraulics",
    "/electrical",
    "/fuel",
    "/consumables",
    "/autopilot",
    "/payload",
    "/position",
    "/orientation",
    "/velocities",
    "/accelerations",
    "/environment",
    "/instrumentation",
    "/rendering",
];

/// Corrections applied to the aircraft's **scripts** when they are loaded.
///
/// The aircraft data is FlightGear's source of truth: a rule here patches the
/// copy the renderer reads (never the file on disk) and every hit is logged, so
/// a data bug is fixed without hiding it. Format and rationale:
/// `assets/overlay/README.md`.
const OVERLAYS: &str = include_str!("../../../assets/overlay/patches.txt");

/// Aircraft scripts the renderer **does not load** because it implements the same
/// function in Rust (`assets/overlay/skip-scripts.txt`, `<aircraft>|<file>`).
const SKIPPED_SCRIPTS: &str = include_str!("../../../assets/overlay/skip-scripts.txt");

fn skipped_script(aircraft: &str, file: &str) -> bool {
    SKIPPED_SCRIPTS
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_once('|'))
        .any(|(a, f)| a.trim() == aircraft && f.trim() == file)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Overlay {
    aircraft: String,
    file: String,
    find: String,
    replace: String,
}

/// Parse `patches.txt` (`aircraft|file|find|replace`, `#` for comments).
fn parse_overlays(text: &str) -> Vec<Overlay> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split('|').map(str::trim);
            let aircraft = parts.next()?.to_string();
            let file = parts.next()?.to_string();
            let find = parts.next()?.to_string();
            let replace = parts.next()?.to_string();
            if aircraft.is_empty() || file.is_empty() || find.is_empty() {
                log::warn!("overlay: regola incompleta, ignorata: {line}");
                return None;
            }
            Some(Overlay {
                aircraft,
                file,
                find,
                replace,
            })
        })
        .collect()
}

fn overlays() -> &'static Vec<Overlay> {
    static PARSED: std::sync::OnceLock<Vec<Overlay>> = std::sync::OnceLock::new();
    PARSED.get_or_init(|| parse_overlays(OVERLAYS))
}

/// Apply the overlay rules of one aircraft file. Returns the patched source and
/// how many replacements happened.
fn apply_overlays(source: &str, aircraft: &str, file: &str) -> (String, usize) {
    apply_rules(source, aircraft, file, overlays())
}

/// The matching itself, against a rule list: the file is empty today (no
/// aircraft needs a patch, C155), so the parser and the matching are tested on
/// their own rules instead of on whatever the repository happens to carry.
fn apply_rules(source: &str, aircraft: &str, file: &str, rules: &[Overlay]) -> (String, usize) {
    let mut out = source.to_string();
    let mut hits = 0;
    for rule in rules {
        if rule.aircraft != aircraft || rule.file != file {
            continue;
        }
        let count = out.matches(&rule.find).count();
        if count > 0 {
            out = out.replace(&rule.find, &rule.replace);
            hits += count;
        }
    }
    (out, hits)
}

/// FlightGear's global Nasal library, embedded at build time.
///
/// Aircraft scripts call `string.*` and `geo.*` (`string.trim`, `string.scanf`,
/// `geo.Coord.new()`, …): without them every callback using them raised
/// `undefined symbol` and the aircraft's mechanism stopped. The files are
/// vendored in `assets/nasal/` (see the README there for provenance and how to
/// update them) and loaded **before** the aircraft's scripts, once per runtime.
struct LibraryFile {
    /// File name as FlightGear has it (used in log messages).
    name: &'static str,
    src: &'static str,
    /// Module to load it as (`string.nas` → `string.trim`), or `None` for the
    /// files whose names belong to the global namespace (the unit constants).
    module: Option<&'static str>,
}

const GLOBAL_LIBRARY: &[LibraryFile] = &[
    LibraryFile {
        name: "constants.nas",
        src: include_str!("../../../assets/nasal/constants.nas"),
        module: None,
    },
    LibraryFile {
        name: "string.nas",
        src: include_str!("../../../assets/nasal/string.nas"),
        module: Some("string"),
    },
    LibraryFile {
        name: "geo.nas",
        src: include_str!("../../../assets/nasal/geo.nas"),
        module: Some("geo"),
    },
];

/// Uno script dichiarato in `<nasal>`: file esterno oppure `<script>` inline.
pub enum NasalScript {
    File(String),
    Inline(String),
}

/// Trova il `-set.xml` di un aereo in `root` (esclude le varianti `-Test-`).
pub fn find_set_file(root: &Path) -> Option<PathBuf> {
    let mut best: Option<PathBuf> = None;
    let dir_name = root.file_name().map(|f| f.to_string_lossy().into_owned());
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let p = entry.path();
        let name = p.file_name().map(|f| f.to_string_lossy().into_owned())?;
        if !name.ends_with("-set.xml") || name.contains("-Test-") {
            continue;
        }
        // preferisce `<cartella>-set.xml`
        if let Some(d) = &dir_name {
            if name == format!("{d}-set.xml") {
                return Some(p);
            }
        }
        if best.is_none() {
            best = Some(p);
        }
    }
    best
}

/// Percorso `Aircraft/<nome>/…` o relativo → file reale.
pub fn resolve_in(search: &[PathBuf], path: &str) -> Option<PathBuf> {
    let p = Path::new(path);
    if p.is_absolute() && p.is_file() {
        return Some(p.to_path_buf());
    }
    let rel = path
        .strip_prefix("Aircraft/")
        .and_then(|r| r.split_once('/'));
    for base in search {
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

/// Visita ricorsivamente un file di proprietà seguendo `include="…"`.
pub(crate) fn walk_includes(
    text: &str,
    search: &[PathBuf],
    visit: &mut dyn FnMut(roxmltree::Node<'_, '_>),
) {
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return;
    };
    fn go(
        node: roxmltree::Node<'_, '_>,
        search: &[PathBuf],
        visit: &mut dyn FnMut(roxmltree::Node<'_, '_>),
        depth: usize,
    ) {
        if depth > 16 {
            return;
        }
        visit(node);
        for child in node.children().filter(|c| c.is_element()) {
            go(child, search, visit, depth + 1);
        }
        if let Some(inc) = node.attribute("include") {
            if let Some(p) = resolve_in(search, inc) {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    if let Ok(d) = roxmltree::Document::parse(&t) {
                        go(d.root_element(), search, visit, depth + 1);
                    }
                }
            }
        }
    }
    go(doc.root_element(), search, visit, 0);
}

/// Script dichiarati in `<nasal>` (in ordine di documento, include compresi).
pub fn nasal_scripts(set_file: &Path, search: &[PathBuf]) -> Vec<NasalScript> {
    let Ok(text) = std::fs::read_to_string(set_file) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk_includes(&text, search, &mut |node| {
        if !node.has_tag_name("file") && !node.has_tag_name("script") {
            return;
        }
        // serve un antenato <nasal>
        let mut cur = node.parent();
        let mut inside = false;
        while let Some(p) = cur {
            if p.has_tag_name("nasal") {
                inside = true;
                break;
            }
            cur = p.parent();
        }
        if !inside {
            return;
        }
        let Some(txt) = node.text().map(str::trim).filter(|t| !t.is_empty()) else {
            return;
        };
        if node.has_tag_name("file") {
            out.push(NasalScript::File(txt.to_string()));
        } else {
            out.push(NasalScript::Inline(txt.to_string()));
        }
    });
    out
}

/// Carica i default delle proprietà dal `-set.xml` dell'aereo.
///
/// FG parte con il `<sim>` (e il resto) del set-file: senza questi valori le
/// `<condition>` dei modelli risultano tutte false e i pezzi "spariscono".
pub fn load_aircraft_defaults(
    tree: &mut Tree,
    set_file: &Path,
    search: &[PathBuf],
) -> Result<usize, String> {
    let text = std::fs::read_to_string(set_file).map_err(|e| e.to_string())?;
    let mut res = FileIncludes {
        search: search.to_vec(),
    };
    tree.load_xml_with(&text, "/", &mut res)
}

/// Prepara un `NasalRuntime` per un aereo: default delle proprietà + script di
/// avvio dichiarati in `<nasal>` (come `FGNasalSys::loadScriptDirectory`).
pub fn startup(root: &Path) -> Option<(NasalRuntime, PathBuf)> {
    let set_file = find_set_file(root)?;
    let search = vec![root.to_path_buf()];
    let mut rt = NasalRuntime::new(search.clone());
    // 1. default delle proprietà
    if let Err(e) =
        rt.with_host(|_, host| load_aircraft_defaults(&mut host.tree, &set_file, &search))
    {
        log::warn!("property defaults {}: {e}", set_file.display());
        return Some((rt, set_file));
    }
    // 2. script Nasal dichiarati (`<nasal><file>` / `<script>`)
    let scripts = nasal_scripts(&set_file, &search);
    let total = scripts.len();
    for s in scripts {
        match s {
            NasalScript::File(p) => {
                rt.run_file(&p);
            }
            NasalScript::Inline(src) => rt.run_source(&src, "<set-script>"),
        }
    }
    log::debug!(
        "Nasal: {total} script dichiarati, {} eseguiti, {} errori",
        rt.scripts_run,
        rt.errors.len()
    );
    // 3. "primo giro" del gestore eventi: i timer a 0 e i listener iniziali
    rt.pump(0.0);
    Some((rt, set_file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_aircraft(set_xml: &str, extra: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fg-host-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("test-set.xml"), set_xml).unwrap();
        for (name, src) in extra {
            let p = dir.join(name);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, src).unwrap();
        }
        dir
    }

    #[test]
    fn setprop_getprop_between_nasal_and_properties() {
        let dir = temp_aircraft(
            r#"<PropertyList>
                 <sim><speed type="double">2.5</speed></sim>
                 <nasal><general><script>
                   setprop("/result/double", getprop("/sim/speed") * 2);
                   setprop("/result/name", "g91" ~ getprop("/sim/speed"));
                 </script></general></nasal>
               </PropertyList>"#,
            &[],
        );
        let set_file = dir.join("test-set.xml");
        let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
        let (ran, errs) = rt.run_aircraft_scripts(&set_file);
        assert_eq!((ran, errs), (1, 0), "errori: {:?}", rt.errors);
        let props = rt.prop_map();
        assert_eq!(
            props.get("/result/double"),
            Some(&fg_scene::props::PropValue::Number(5.0))
        );
        assert_eq!(
            props.get("/result/name"),
            Some(&fg_scene::props::PropValue::Text("g912.5".into()))
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn get_node_creates_the_node_when_asked_like_flightgear() {
        // FG's `props.globals.getNode(path, create)`: with `create` the node is
        // made and returned, so the idiom every aircraft uses
        // (`getNode("…", 1).getValue()`) works. Without it they got
        // `nil.getValue()` and the mechanism stopped — the G91 engine start.
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"var n = props.globals.getNode("/prova/nodo", 1);
               n.setValue(7);
               var creato = getprop("/prova/nodo");
               var assente = props.globals.getNode("/prova/mai-esistito");"#,
            "prova.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        let map = rt.prop_map();
        assert_eq!(
            map.get("/prova/nodo").and_then(|v| v.as_number()),
            Some(7.0),
            "il nodo creato da getNode(path, 1) esiste e si può scrivere"
        );
        assert!(
            !map.contains_key("/prova/mai-esistito"),
            "senza create non si crea niente"
        );
        // Il nodo appena creato non ha un valore: `getValue()` deve restituire
        // nil, non un errore (in FG è così, e gli script degli aerei ci contano).
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"var nuovo = props.globals.getNode("/prova/nuovo", 1).getValue();"#,
            "prova2.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
    }

    #[test]
    fn a_script_write_to_the_fdm_subtree_is_offered_as_a_command() {
        // È il percorso che l'avviamento motore del G91 usa per gli interruttori:
        // `setprop("/fdm/jsbsim/systems/…", 1)`. Il viewer li rimanda a JSBSim; qui
        // si verifica che l'host li esponga (C153).
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"settimer(func { setprop("/fdm/jsbsim/systems/manual-switches/cockpit/sw-battery-trigger", 1); }, 0.1);"#,
            "prova.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        rt.discard_pending_changes();
        let _ = rt.take_written();
        rt.pump(0.2);
        let written = rt.take_written();
        assert!(
            written.iter().any(|(p, v)| p
                == "/fdm/jsbsim/systems/manual-switches/cockpit/sw-battery-trigger"
                && v.as_f64() == 1.0),
            "comandi scritti: {written:?}"
        );
    }

    #[test]
    fn an_initial_listener_gets_a_real_node() {
        // `string.nas` does exactly this: `setlistener(path, func(n)
        // n.getBoolValue(), 1, 0)`. With `nil` as the argument the callback died
        // on the first turn.
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"var letto = nil;
               setlistener("/prova/flag", func(n) { letto = n.getBoolValue(); }, 1, 0);"#,
            "aereo.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        rt.pump(0.1);
        assert!(
            !rt.errors.iter().any(|e| e.contains("getBoolValue")),
            "la callback iniziale ha ricevuto un nodo: {:?}",
            rt.errors
        );
    }

    #[test]
    fn overlays_patch_the_copy_and_say_how_many() {
        let rules = parse_overlays(
            "# commento\n\
             G91-R1B_HD|Nasal/Engine/engine_starter.nas|propulsion/engine[0]/n1|propulsion/engine/n1\n\
             \n\
             ALTRO|a.nas|x|y\n",
        );
        assert_eq!(rules.len(), 2, "regole: {rules:?}");
        assert_eq!(rules[0].aircraft, "G91-R1B_HD");
        assert_eq!(rules[0].file, "Nasal/Engine/engine_starter.nas");
        let src = "a = getprop(\"fdm/jsbsim/propulsion/engine[0]/n1\");\n";
        let (patched, hits) =
            apply_rules(src, "G91-R1B_HD", "Nasal/Engine/engine_starter.nas", &rules);
        assert_eq!(hits, 1);
        assert!(patched.contains("propulsion/engine/n1"));
        assert!(!patched.contains("engine[0]"));
        // altro aereo o altro file: niente
        assert_eq!(apply_rules(src, "ALTRO", "x.nas", &rules).1, 0);
    }

    #[test]
    fn a_script_reads_the_indexed_engine_path_unchanged() {
        // Nessuna regola tocca piu' l'avviamento del G91 (C155): il percorso
        // indicizzato e' quello giusto e il renderer lo pubblica.
        let src = "setprop(\"/prova/n1\", getprop(\"fdm/jsbsim/propulsion/engine[0]/n1\"));";
        let (patched, hits) = apply_overlays(src, "G91-R1B_HD", "Nasal/Engine/engine_starter.nas");
        assert_eq!(hits, 0);
        assert_eq!(patched, src);
    }

    #[test]
    fn loading_a_script_does_not_touch_the_aircraft_file() {
        // La copia caricata è quella corretta: il file su disco resta com'era
        // (l'aereo è la fonte di verità, anche con una regola che lo tocca).
        let dir = std::env::temp_dir().join(format!("fg-assets-overlay-{}", std::process::id()));
        let aircraft = dir.join("G91-R1B_HD/Nasal/Engine");
        std::fs::create_dir_all(&aircraft).expect("mkdir");
        let script = aircraft.join("engine_starter.nas");
        let original = "setprop(\"/prova/n1\", getprop(\"fdm/jsbsim/propulsion/engine[0]/n1\"));";
        std::fs::write(&script, original).expect("write");
        let mut rt = NasalRuntime::new(vec![dir.join("G91-R1B_HD")]);
        assert!(rt.run_file("Aircraft/G91-R1B_HD/Nasal/Engine/engine_starter.nas"));
        assert_eq!(
            std::fs::read_to_string(&script).expect("read"),
            original,
            "il file dell'aereo non viene toccato"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_canvas_api_records_what_the_collimator_script_declares() {
        // The G91's `SFOM_83A_01.nas`, verbatim in the parts that matter.
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"var c = canvas.new({"name": "SFOM83A", "size": [512, 512], "mipmapping": 1});
               c.name = "SFOM83A";
               c.addPlacement({"node": "Collimator_glass_TargetDOWN"});
               c.setColorBackground(0.0, 0.1, 0.0, 0.2);
               var root = c.createGroup();
               var child = root.createChild("image")
                   .setFile("Aircraft/…/Cross.png")
                   .setTranslation(0, 0)
                   .setSize(384, 384);
               var path = child.getPath();"#,
            "SFOM_83A_01.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        let canvases = rt.canvases();
        assert_eq!(canvases.len(), 1, "una superficie");
        let c = &canvases[0];
        assert_eq!(c.name, "SFOM83A");
        assert_eq!(c.size, [512, 512]);
        assert_eq!(
            c.placements,
            vec!["Collimator_glass_TargetDOWN".to_string()]
        );
        assert_eq!(c.background[3], 0.2);
        assert_eq!(c.elements.len(), 2, "gruppo + immagine");
        assert_eq!(c.elements[0].kind, "group");
        assert_eq!(c.elements[1].kind, "image");
        assert!(
            c.elements[1]
                .file
                .as_deref()
                .unwrap_or("")
                .ends_with("Cross.png")
        );
        assert_eq!(c.elements[1].size, [384.0, 384.0]);
        assert_eq!(c.elements[1].parent, Some(0), "l'immagine sta nel gruppo");
    }

    #[test]
    fn an_unknown_canvas_method_is_ignored_but_named() {
        // A Canvas method we do not draw must not stop the script, but the limit
        // has to be visible (the project rule: nothing fails silently).
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"var c = canvas.new({"name": "x", "size": [8, 8]});
               c.setGradientFill({"start": [0, 0], "end": [1, 1]});
               var ok = 1;"#,
            "canvas.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        let summary = rt.canvas_summary();
        assert!(
            summary.contains("Canvas.setGradientFill"),
            "il metodo ignorato è nominato: {summary}"
        );
    }

    #[test]
    fn the_global_library_gives_string_and_geo_to_the_scripts() {
        // Aircraft scripts call `string.trim`, `string.uc`, `geo.Coord.new()`:
        // without the vendored library they raised `undefined symbol` and the
        // mechanism stopped.
        let mut rt = NasalRuntime::new(Vec::new());
        assert!(
            !rt.errors
                .iter()
                .any(|e| e.contains("string.nas") || e.contains("geo.nas")),
            "libreria globale: {:?}",
            rt.errors
        );
        rt.run_source(
            r#"var t = string.trim("  ciao  ");
               var u = string.uc("abc");
               var c = geo.Coord.new();
               c.set_latlon(47.0, 11.0, 500.0);"#,
            "aereo.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        let map = rt.prop_map();
        let _ = map;
    }

    #[test]
    fn aircraft_scripts_can_ask_for_a_dialog() {
        // Il G91 fa esattamente questo in `Nasal/menu.nas`:
        // `gui.Dialog.new(id, path).open()`.
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"var d = gui.Dialog.new("sim/gui/dialogs/G91/Engine/dialog",
                                     "Aircraft/G91-R1B_HD/Dialogs/G91-Engine.xml");
               d.open();"#,
            "menu.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        let asked = rt.take_pending_dialogs();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].0, "sim/gui/dialogs/G91/Engine/dialog");
        assert!(asked[0].1.ends_with("Dialogs/G91-Engine.xml"));
        // prese e rimosse: la seconda lettura è vuota
        assert!(rt.take_pending_dialogs().is_empty());
    }

    #[test]
    fn nested_array_assignment_and_open_like_the_g91_menu() {
        // `Nasal/menu.nas` does exactly this (its `dialogsMenu` table):
        //   t["F1Menu"] = [id, path, nil];
        //   t["F1Menu"][2] = gui.Dialog.new(t["F1Menu"][0], t["F1Menu"][1]);
        //   t["F1Menu"][2].open();
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"var table = {};
               table["F1Menu"] = ["sim/x/dialog", "Aircraft/Dialogs/F1.xml", nil];
               table["F1Menu"][2] = gui.Dialog.new(table["F1Menu"][0], table["F1Menu"][1]);
               table["F1Menu"][2].open();"#,
            "menu.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        let asked = rt.take_pending_dialogs();
        assert_eq!(asked.len(), 1, "asked: {asked:?}");
        assert!(asked[0].1.ends_with("F1.xml"));
    }

    #[test]
    fn listeners_fire_after_the_change() {
        let dir = temp_aircraft(
            r#"<PropertyList>
                 <sim><level type="int">1</level></sim>
                 <nasal><script>
                   setlistener("/sim/level", func(node) {
                     setprop("/result/seen", node.getValue() * 10);
                   });
                 </script></nasal>
               </PropertyList>"#,
            &[],
        );
        let set_file = dir.join("test-set.xml");
        let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
        rt.run_aircraft_scripts(&set_file);
        // nessun cambio: il listener non è ancora scattato
        assert!(!rt.prop_map().contains_key("/result/seen"));
        rt.with_host(|_, host| host.tree.set("/sim/level", PropValue::Int(4)));
        rt.pump(0.0);
        assert_eq!(
            rt.prop_map().get("/result/seen"),
            Some(&fg_scene::props::PropValue::Number(40.0))
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_value_mirrored_from_the_scene_wakes_the_listener_without_becoming_a_command() {
        // L'avviamento motore del G91 parte da un listener su
        // `/fdm/jsbsim/systems/starter/gui/autostart-activate`, che il pannello
        // scrive nello specchio scena→script: un valore che *non* è un comando
        // dello script, ma che deve comunque svegliare il listener (C155).
        let mut rt = NasalRuntime::new(Vec::new());
        rt.run_source(
            r#"setlistener("/fdm/jsbsim/systems/starter/gui/autostart-activate", func(node) {
                   setprop("/prova/fase", node.getValue());
               });"#,
            "engine_starter.nas",
        );
        assert!(rt.errors.is_empty(), "errori: {:?}", rt.errors);
        rt.pump(0.0);
        let _ = rt.take_written();
        let mut tree = fg_props::Tree::new();
        tree.set(
            "/fdm/jsbsim/systems/starter/gui/autostart-activate",
            PropValue::Int(1),
        );
        assert_eq!(rt.sync_from_tree(&tree, &["/fdm"]), 1);
        rt.pump(0.0);
        assert_eq!(
            rt.prop_map().get("/prova/fase"),
            Some(&fg_scene::props::PropValue::Number(1.0)),
            "il listener deve essere scattato sul valore dello specchio"
        );
        // …ma il valore dello specchio non torna all'FDM come comando.
        let written = rt.take_written();
        assert!(
            !written
                .iter()
                .any(|(p, _)| p.contains("autostart-activate")),
            "scritture: {written:?}"
        );
    }

    #[test]
    fn timers_run_on_pump_and_honour_the_delay() {
        let dir = temp_aircraft(
            r#"<PropertyList>
                 <nasal><script>
                   settimer(func { setprop("/result/now", 1); }, 0.25);
                 </script></nasal>
               </PropertyList>"#,
            &[],
        );
        let set_file = dir.join("test-set.xml");
        let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
        rt.run_aircraft_scripts(&set_file);
        assert!(!rt.prop_map().contains_key("/result/now"));
        rt.pump(0.1); // non ancora scaduto
        assert!(!rt.prop_map().contains_key("/result/now"));
        rt.pump(0.2);
        assert_eq!(
            rt.prop_map().get("/result/now"),
            Some(&fg_scene::props::PropValue::Number(1.0))
        );
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn io_include_and_included_files() {
        let dir = temp_aircraft(
            r#"<PropertyList>
                 <nasal><script>
                   io.include("Nasal/extra.nas");
                   setprop("/result/after", getprop("/result/from-include"));
                 </script></nasal>
               </PropertyList>"#,
            &[("Nasal/extra.nas", "setprop(\"/result/from-include\", 7);\n")],
        );
        let set_file = dir.join("test-set.xml");
        let mut rt = NasalRuntime::with_set_file(&set_file, vec![dir.clone()]).unwrap();
        let (ran, errs) = rt.run_aircraft_scripts(&set_file);
        assert_eq!(errs, 0, "errori: {:?}", rt.errors);
        // il runtime conta lo script principale: l'include gira dentro
        // l'interprete (sincrono) e non passa dal contatore
        assert_eq!(ran, 1);
        // `io.include` è sincrono, come in FG: il file incluso è già eseguito
        assert_eq!(
            rt.prop_map().get("/result/after"),
            Some(&fg_scene::props::PropValue::Number(7.0))
        );
        rt.pump(0.0);
        let props = rt.prop_map();
        assert_eq!(
            props.get("/result/from-include"),
            Some(&fg_scene::props::PropValue::Number(7.0))
        );
        std::fs::remove_dir_all(dir).ok();
    }
}

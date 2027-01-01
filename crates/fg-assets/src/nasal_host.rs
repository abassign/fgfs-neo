//! Binding di FlightGear per l'interprete Nasal (`crate::nasal_host`).
//!
//! Implementa il lato applicativo di [`fg_nasal::Host`]:
//!
//! | FG (`src/Scripting/…`) | qui |
//! |---|---|
//! | `nasal-props.cxx`: `setprop`, `getprop`, `setlistener` | [`FgNasalHost::call`] |
//! | `props.Node` (`NasalSys.cxx`, cppbind) | ghost `props.Node` con [`FgNasalHost::member`] |
//! | `SGEventMgr` / `settimer` / `maketimer` | [`Timer`] + [`FgNasalHost::tick`] |
//! | `iolib.cxx` + `io.nas`: `io.include`, `io.load_nasal`, `io.read_properties` | [`FgNasalHost::io_include`], `nasal_io.rs` |
//! | `mathlib.c`: modulo `math` | [`math_module`] |
//! | `Nasal/{string,geo,modules,std}.nas` (libreria di fgdata) | [`GLOBAL_LIBRARY`] (`assets/nasal/`) |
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
/// Handle di `open(path)` (il `ioghost` di `iolib.c`). Serve a `io.nas`, che
/// legge un file con `open` + `read` + `bits.string` invece di una funzione
/// dedicata: è il codice di fgdata, non il nostro.
pub const FILE_TAG: &str = "io.File";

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

#[derive(Clone, Debug)]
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

impl Default for CanvasElementRecord {
    fn default() -> Self {
        Self {
            kind: String::new(),
            parent: None,
            file: None,
            text: String::new(),
            translation: [0.0; 2],
            size: [0.0; 2],
            // An element nobody scaled is at 1:1 (the struct's `Default`
            // would read as a zero-sized image).
            scale: [1.0, 1.0],
            visible: true,
        }
    }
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
    /// The navigation database, when one was handed over ([`FgNasalHost::attach_navdata`]):
    /// `airportinfo`/`findAirportsWithinRange` answer from it, and the host
    /// publishes what it knows in the tree (`/sim/airport/*`, `/sim/navdata/*`).
    pub(crate) navdata: Option<std::sync::Arc<crate::navdata::Store>>,
    /// Ultimo `(lat, lon)` per cui si è pubblicato il campo più vicino: non si
    /// riscrive la stessa proprietà a ogni frame (un `set` è anche un evento).
    navdata_position: Option<(f64, f64)>,
    /// Tempo virtuale accumulato dall'ultima ricerca dell'aeroporto più vicino.
    navdata_elapsed: f64,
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
    /// Cambi già registrati come comandi (`written`) e non ancora offerti ai
    /// listener: in FG una `setprop` è **un** evento, comando *e* notifica (C160).
    notify: Vec<Change>,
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
    /// File aperti da `open(path)`: solo il percorso, si legge dall'inizio (è
    /// l'unico uso che fa `io.nas`: `readfile` legge il file intero).
    files: Vec<PathBuf>,
    /// callback Nasal da eseguire (listener, timer): le esegue `Interp::pump`
    callbacks: Vec<(Value, Value, Vec<Value>)>,
    /// Callback che FG esegue **dentro** la chiamata: l'`initial` di
    /// `setlistener` (`NasalSys::setListener` chiama subito). L'interprete le
    /// esegue appena questa chiamata ritorna (`take_immediate_calls`).
    immediate: Vec<(Value, Value, Vec<Value>)>,
    /// File da eseguire **dentro** la chiamata, come in FG: `io.include`
    /// (chunk) e `io.load_nasal` (modulo). L'interprete li esegue appena
    /// questa chiamata ritorna (`take_scripts`).
    scripts: Vec<fg_nasal::interp::PendingScript>,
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
            navdata: None,
            navdata_position: None,
            navdata_elapsed: 0.0,
            listeners: Vec::new(),
            files: Vec::new(),
            written: Vec::new(),
            external_changes: Vec::new(),
            notify: Vec::new(),
            canvases: Vec::new(),
            canvas_ignored: std::collections::BTreeMap::new(),
            timers: Vec::new(),
            next_timer: 0,
            search: Vec::new(),
            detached: 0,
            callbacks: Vec::new(),
            immediate: Vec::new(),
            scripts: Vec::new(),
            clock: 0.0,
            dialogs_open: Vec::new(),
            dialogs_seen: Vec::new(),
            dialog_current: None,
            log_prefix: "/nasal".into(),
        }
    }

    /// Hand over the navigation database (see [`crate::navdata`]).
    pub fn attach_navdata(&mut self, store: std::sync::Arc<crate::navdata::Store>) {
        self.navdata = Some(store);
    }

    /// Aircraft position from the tree (`/position/*`, FG's own root).
    pub(crate) fn aircraft_position(&self) -> Option<(f64, f64)> {
        let lat = self.tree.get("/position/latitude-deg")?.as_f64();
        let lon = self.tree.get("/position/longitude-deg")?.as_f64();
        Some((lat, lon))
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
            // funzioni di `iolib` che FG espone **anche** come globali
            "stat",
            "readln",
            "maketimestamp",
            // `NasalPositioned.cxx` (`geodinfo`, `geodtocart`, `carttogeod`):
            // FG le dà come globali, e `fgdata/Nasal/geo.nas` ci costruisce
            // sopra `Coord.to_cart()` (linea 105: `geodtocart(...)`).
            "geodinfo",
            "geodtocart",
            "carttogeod",
            // `airportinfo()`, `findAirportsWithinRange()`: nav database.
            "airportinfo",
            "findAirportsWithinRange",
            // `navinfo()`, `findNavaidsWithinRange()`, `findNavaidsByID()`,
            // `findFixesByID()`: the same database (C170).
            "navinfo",
            "findNavaidsWithinRange",
            "findNavaidsByID",
            "findFixesByID",
            // `globals.nas`: `isahash(obj) and obj["parents"]` — pure Nasal in
            // FG, and `modules.nas` (the aircraft's module loader) needs it.
            "isa",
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
        // `props.getNode(path, create)` — fgdata's `props.nas` defines it as
        // `call(props.globals.getNode, arg, props.globals)`, and the libraries
        // use it (`modules.nas` line 32). One line, same semantics.
        props.set(
            fg_nasal::value::Key::Str(Rc::from("getNode")),
            Value::Builtin("props.getNode"),
        );
        // `props.dump(node)`: the G91's collimator script calls it right after
        // building its Canvas; missing it stopped `SFOM_83A_01.nas` (C215).
        props.set(
            fg_nasal::value::Key::Str(Rc::from("dump")),
            Value::Builtin("props.dump"),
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
            "io.load_nasal",
            "io.read_properties",
            "io.write_properties",
            "io.stat",
            "io.readfile",
            "io.writefile",
            "io.subdirectories",
            "io.is_directory",
            "io.is_file",
            "io.exists",
        ] {
            let short = f.rsplit('.').next().unwrap_or(f);
            io.set(
                fg_nasal::value::Key::Str(Rc::from(short)),
                Value::Builtin(f),
            );
        }
        g.define("io", Value::hash(io));
        // `bits` (`bitslib.c`): le sole due funzioni usate da fgdata sono i
        // buffer binari (`bits.buf(n)`/`bits.string(buf)`), che `io.nas` usa in
        // `readfile`. Implementate come vettori di byte: `bits.value` e
        // `bits.switch` (campi a larghezza fissa, campi IEEE) restano fuori e
        // rispondono "non legata", così il limite si vede.
        let mut bits = fg_nasal::value::Hash::new();
        for (name, builtin) in [
            ("buf", "bits.buf"),
            ("string", "bits.string"),
            ("value", "bits.value"),
            ("switch", "bits.switch"),
        ] {
            bits.set(
                fg_nasal::value::Key::Str(Rc::from(name)),
                Value::Builtin(builtin),
            );
        }
        g.define("bits", Value::hash(bits));
        // `open`/`read`/`close`: globali in FG (`iolib.c`), usate da `io.nas`.
        for name in ["open", "read", "close"] {
            g.define(name, Value::Builtin(static_name(name)));
        }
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
    /// Risolve un percorso **esistente** (file *o* directory: `stat`,
    /// `directory` e `io.subdirectories` di fgdata lavorano sulle directory, e
    /// chiedendo `is_file()` tornavano `nil` — era il motivo per cui
    /// `modules.nas` si fermava su `foreach` di un non-vettore).
    pub fn resolve(&self, path: &str) -> Option<PathBuf> {
        let p = Path::new(path);
        if p.is_absolute() && p.exists() {
            return Some(p.to_path_buf());
        }
        // `Aircraft/<nome>/…` → percorso relativo alla radice dell'aereo
        let rel = path
            .strip_prefix("Aircraft/")
            .and_then(|r| r.split_once('/'));
        for base in &self.search {
            if let Some((_, tail)) = rel {
                let c = base.join(tail);
                if c.exists() {
                    return Some(c);
                }
            }
            let c = base.join(path);
            if c.exists() {
                return Some(c);
            }
        }
        None
    }

    /// `setlistener` / `_setlistener`: `(path, func, initial, persistent)`.
    fn add_listener_from_nasal(&mut self, args: &[Value]) -> Result<Value, String> {
        // FG accetta **sia** un percorso sia un `props.Node` (`debug.nas`:600
        // registra un listener direttamente sul nodo `_enableN`). Per un nodo si
        // usa il suo percorso, come fa `Nasal/props.nas`.
        let path = match args.first() {
            Some(Value::Str(s)) => s.to_string(),
            Some(v) if v.ghost_id().is_some_and(|g| g.tag == NODE_TAG) => {
                let id = node_id(v).ok_or("setlistener: nodo non valido")?;
                self.tree.path_of(id)
            }
            _ => return Err("setlistener(path, func)".into()),
        };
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
            // **Subito**, non al prossimo `pump`: in FG `setListener` chiama la
            // funzione dentro la chiamata (vedi `Host::take_immediate_calls`).
            self.immediate.push((func, Value::Nil, vec![node]));
        }
        Ok(Value::Num(id as f64))
    }

    fn io_include(&mut self, path: &str) -> bool {
        let Some(p) = self.resolve(path) else {
            // Non è su disco: può essere uno dei file della libreria che
            // l'ambiente incorpora (`std.nas` → `Nasal/std/Vector.nas`).
            let Some(src) = vendored_include(path) else {
                log::debug!("Nasal: io.include non trovato: {path}");
                return false;
            };
            let name = path.rsplit('/').next().unwrap_or(path).to_string();
            self.scripts.push(fg_nasal::interp::PendingScript::Source {
                name,
                src: src.to_string(),
            });
            return true;
        };
        match std::fs::read_to_string(&p) {
            Ok(src) => {
                let name = p
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
                self.scripts
                    .push(fg_nasal::interp::PendingScript::Source { name, src });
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
            if node.is_nil() {
                log::debug!(
                    "listener su {}: il cambio {:?} non è nell'albero",
                    ch.path,
                    ch.path
                );
            }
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
    // `Value::Builtin` porta un `&'static str`: il nome si "dimentica" una volta
    // sola. **Qui non c'è nessuna politica** (prima c'era anche un elenco di nomi
    // ammessi, che doveva restare allineato a `install`: non lo è stato e
    // `stat`/`readln` finirono con nome vuoto — "funzione Nasal non legata: " in
    // `io.nas`). Se un nome non è implementato lo dice il `match` di `call`; i
    // metodi Canvas che non disegniamo si ignorano **lì**, con un contatore
    // (`canvas_ignored`) che li rende visibili, come vuole la regola del progetto.
    Box::leak(name.to_string().into_boxed_str())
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

/// `isa(obj, class)` walking `parents` (fgdata's `globals.nas`). Bounded: a
/// class graph with a cycle would otherwise recurse for ever.
fn is_instance_of(obj: &Value, class: &Value, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    let Value::Hash(h) = obj else {
        return false;
    };
    let parents = h
        .borrow()
        .get(&fg_nasal::value::Key::Str(Rc::from("parents")));
    let Some(Value::Vec(list)) = parents else {
        return false;
    };
    let list = list.borrow().clone();
    list.iter()
        .any(|c| fg_nasal::interp::equal(c, class) || is_instance_of(c, class, depth + 1))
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

    fn take_immediate_calls(&mut self) -> Vec<(Value, Value, Vec<Value>)> {
        std::mem::take(&mut self.immediate)
    }

    fn call(&mut self, name: &str, me: &Value, args: &[Value]) -> Result<Value, String> {
        // Un meccanismo, un file: `io.*` e le funzioni di file che FG dà come
        // globali vivono in `nasal_io.rs` (ADR 0004 §3).
        if io_api::owns(name) {
            return self.call_io(name, args);
        }
        // `NasalPositioned.cxx` (`geodinfo`, `geodtocart`, `carttogeod`): un
        // meccanismo, un file (`nasal_positioned.rs`, ADR 0004 S3).
        if positioned_api::owns(name) {
            return self.call_positioned(name, args);
        }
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
                let got = self.tree.get(&path).map(|v| from_prop(&v));
                // Diagnostica a `trace`: quali `getprop` tornano nil e quali no.
                // È ciò che serve a rispondere a «perché questa catena `~` è
                // non-scalar?» senza aggiungere print temporanei agli script.
                log::trace!("Nasal getprop {path} -> {:?}", got);
                Ok(got.unwrap_or(Value::Nil))
            }
            "setlistener" => {
                // FG's `setlistener` takes a **path or a node**: `modules.nas`
                // passes `props.Node` objects (`setlistener(obj.reloadN, func)`),
                // and with a path-only version the whole module loader stopped
                // (C164).
                let path = match args.first() {
                    Some(v) => match node_id(v) {
                        Some(id) => self.tree.path_of(id),
                        None => sarg(0).ok_or("setlistener(path, func)")?,
                    },
                    None => return Err("setlistener(path, func)".into()),
                };
                let func = args.get(1).cloned().unwrap_or(Value::Nil);
                if !matches!(func, Value::Func(_) | Value::Builtin(_)) {
                    return Err("setlistener: secondo argomento non è una funzione".into());
                }
                let id = self.tree.add_listener(&path);
                self.listeners
                    .push((id, fg_props::normalize(&path), func.clone()));
                // `initial` diverso da 0: la callback parte subito col nodo, e il
                // nodo si **crea** se manca. Senza la creazione si passava `nil`
                // a callback come `Nasal/string.nas:498`
                // (`setlistener("/sim/startup/terminal-ansi-colors", func(n)
                // n.getBoolValue(), 1, 0)`), che morivano al primo giro: era il
                // bug gemello del `_setlistener` di basso livello, che invece
                // creava già (C157).
                let initial = args.get(2).and_then(|v| v.to_num_value()).unwrap_or(0.0);
                if initial != 0.0 {
                    let id = self.tree.get_or_create(&fg_props::normalize(&path));
                    let node = Value::ghost(NODE_TAG, id as u64);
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
            // ---------------- nodi di proprietà ----------------
            // `props.Node` di fgdata tiene il ghost SGPropertyNode nel campo
            // `_g` e chiama le primitive di basso livello come
            // `_getNode(me._g, arg)` (`Nasal/props.nas`). Qui il ghost *è* il
            // valore, quindi `_g` restituisce sé stesso: è ciò che rende
            // compatibile il `props.Node` scritto in Nasal con il nostro.
            "Node._g" => Ok(me.clone()),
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
                    // `f_getParent` wraps a NULL pointer: `propNodeGhostCreate`
                    // turns it into `naNil()` (nasal-props.cxx:37).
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
                // `nasal-props.cxx:859` → `propNodeGhostCreate(c, n)` and
                // `propNodeGhostCreate` returns `naNil()` for a missing node:
                // **nil**, not a handle. The G91's livery loop depends on it
                // (`while` terminated by `getNode(...) != nil`), so answering
                // with a handle spins for ever (C157).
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
            "isa" => {
                // `globals.nas`: `if (ishash(obj) and obj["parents"] != nil) foreach
                // (c; obj.parents) if (c == class or isa(c, class)) return 1;`
                let (Some(obj), Some(class)) = (args.first(), args.get(1)) else {
                    return Ok(Value::Num(0.0));
                };
                Ok(Value::Num(if is_instance_of(obj, class, 0) {
                    1.0
                } else {
                    0.0
                }))
            }
            "props.getNode" => {
                let path = sarg(0).unwrap_or_default();
                let create = args.get(1).and_then(|v| v.to_num_value()).unwrap_or(0.0) != 0.0;
                match self.tree.get_node(&fg_props::normalize(&path)) {
                    Some(id) => Ok(Value::ghost(NODE_TAG, id as u64)),
                    None if create => {
                        let id = self.tree.get_or_create(&fg_props::normalize(&path));
                        Ok(Value::ghost(NODE_TAG, id as u64))
                    }
                    None => Ok(Value::Nil),
                }
            }
            "props.dump" => {
                if let Some(id) = args.first().and_then(node_id) {
                    log::debug!("props.dump {}", self.tree.path_of(id));
                }
                Ok(Value::Nil)
            }
            "Node.initNode" => {
                // `props.nas`: a node that exists **without** a value takes the one
                // given here; one that has a value keeps it (`accelerometer/max`,
                // C161).
                let id = node_id(me).ok_or(name)?;
                let rel = sarg(0).ok_or("Node.initNode(path, value, type)")?;
                let path = self.join(id, &rel);
                let nid = self.tree.get_or_create(&path);
                let force = args.get(3).and_then(|v| v.to_num_value()).unwrap_or(0.0) != 0.0;
                if force {
                    self.tree.clear_node_value(nid);
                }
                if force || self.tree.get_value(nid).is_none() {
                    let zero = Value::Num(0.0);
                    let v = args.get(1).unwrap_or(&zero);
                    let pv = match sarg(2) {
                        Some(t) => to_prop(v).coerce(&t),
                        None => to_prop(v),
                    };
                    self.tree.set_node_value(nid, pv);
                }
                Ok(Value::ghost(NODE_TAG, nid as u64))
            }
            // `props.nas`: `addChild(name, min_index=0, append=1)` sopra
            // `_addChild`, cioè **indice libero** e non "il nodo con quel nome".
            // Senza l'append l'aereo che riempie una lista (`radio_ptr175.nas`:
            // 22 `list.addChild("data")`) otteneva **un** figlio solo, e il suo
            // timer moriva su `list[1]` ("vector index 1 out of bounds").
            "Node.addChild" => {
                let id = node_id(me).ok_or(name)?;
                let nm = sarg(0).ok_or("Node.addChild(name)")?;
                let min_index = args.get(1).and_then(|v| v.to_num_value()).unwrap_or(0.0) as i64;
                let append = args
                    .get(2)
                    .map(|v| v.to_num_value().unwrap_or(0.0) != 0.0)
                    .unwrap_or(true);
                let nid = self.add_child(id, &nm, min_index, append);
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
            // `f_removeAllChildren` (`nasal-props.cxx`): il nodo resta, i figli
            // no, e torna il nodo. `Nasal/Gauges/radio_ptr175.nas` lo chiama per
            // ridisegnare il quadrante (senza, il timer del gauge moriva).
            "Node.removeAllChildren" => {
                let id = node_id(me).ok_or(name)?;
                let kids = self.tree.children(id, None);
                for k in kids {
                    let p = self.tree.path_of(k);
                    self.tree.remove_path(&p);
                }
                Ok(me.clone())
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
                let is_element = me.ghost_id().map(|g| g.tag) == Some(ELEMENT_TAG);
                let (canvas_index, parent) = if is_element {
                    let ci = self.canvas_of(id);
                    (ci, Some((id as u64 - self.element_base(ci)) as usize))
                } else {
                    // A Canvas ghost carries its own canvas index, not an
                    // element id: mapping it through `canvas_of` put every
                    // livery canvas's children into the first canvas (C215).
                    (id, None)
                };
                let kind = if name.ends_with("createChild") {
                    sarg(0).unwrap_or_else(|| "group".into())
                } else {
                    "group".into()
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
            // FG registra le funzioni di `iolib` **anche** come globali: `io.nas`
            // chiama `stat(file)` senza prefisso (misurato: era il primo errore
            // del core Nasal).
            "stat" => self.call("io.stat", me, args),
            "readln" => self.call("io.readln", me, args),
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
            // ---------------- io: handle di file e buffer binari ----------
            // `open`/`read`/`close` e `bits.buf`/`bits.string` sono il minimo che
            // `fgdata/Nasal/io.nas` usa per `readfile`; il codice che li usa è
            // **suo**, non nostro (JS-08).
            "open" => {
                let path = sarg(0).ok_or("open(path)")?;
                match self.resolve(&path) {
                    Some(file) => {
                        log::debug!("Nasal io.open: {} -> {}", path, file.display());
                        self.files.push(file);
                        Ok(Value::ghost(FILE_TAG, (self.files.len() - 1) as u64))
                    }
                    None => {
                        log::debug!("Nasal io.open: {path}: non risolto");
                        Ok(Value::Nil)
                    }
                }
            }
            "close" => Ok(Value::Nil),
            "read" => {
                // `read(handle, buffer, n)` → byte letti. Il buffer è un vettore
                // di numeri (vedi `bits.buf`).
                let (Some(Value::Ghost(g)), Some(Value::Vec(buf))) = (args.first(), args.get(1))
                else {
                    return Err("read(handle, buffer, n)".into());
                };
                if g.tag != FILE_TAG {
                    return Err("read: non è un file aperto".into());
                }
                let Some(path) = self.files.get(g.id as usize).cloned() else {
                    return Ok(Value::Num(0.0));
                };
                let want = args.get(2).and_then(|v| v.to_num_value()).unwrap_or(0.0) as usize;
                let data = std::fs::read(&path).map_err(|e| e.to_string())?;
                let n = want.min(data.len()).min(buf.borrow().len());
                log::debug!(
                    "Nasal io.read: {} byte richiesti, {} disponibili, buffer {} -> {n}",
                    want,
                    data.len(),
                    buf.borrow().len()
                );
                for (i, slot) in buf.borrow_mut().iter_mut().take(n).enumerate() {
                    *slot = Value::Num(f64::from(data[i]));
                }
                Ok(Value::Num(n as f64))
            }
            "bits.buf" => {
                let n = args.first().and_then(|v| v.to_num_value()).unwrap_or(0.0);
                Ok(Value::vec(vec![Value::Num(0.0); n.max(0.0) as usize]))
            }
            "bits.string" => {
                let Some(Value::Vec(v)) = args.first() else {
                    return Err("bits.string(buffer)".into());
                };
                let bytes: Vec<u8> = v
                    .borrow()
                    .iter()
                    .map(|x| x.to_num_value().unwrap_or(0.0) as u8)
                    .collect();
                let text = String::from_utf8_lossy(&bytes).into_owned();
                log::debug!(
                    "Nasal bits.string: {} byte -> {} caratteri",
                    bytes.len(),
                    text.len()
                );
                Ok(Value::str(&text))
            }
            "bits.value" | "bits.switch" => {
                Err(format!("{name}: campi a larghezza fissa non implementati"))
            }
            "md5" => Ok(Value::str("00000000000000000000000000000000")),
            "maketimestamp" => Ok(Value::Nil),
            // ---------------- math ----------------
            math if math.starts_with("math.") => Ok(math_call(math, args)),
            // Un metodo Canvas/Element che non disegniamo **non ferma lo
            // script** (regola del progetto: niente fallimenti silenziosi → il
            // limite resta nel log e in `canvas_summary()`), e la catena
            // continua restituendo l'oggetto su cui è stato chiamato.
            name if name.starts_with("Canvas.") || name.starts_with("Element.") => {
                *self.canvas_ignored.entry(name.to_string()).or_insert(0) += 1;
                Ok(me.clone())
            }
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
                let _ = static_name(&format!("{prefix}.{name}"));
                format!("{prefix}.{name}")
            }
            _ => return None,
        };
        Some(Value::Builtin(static_name(&full)))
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
        self.publish_navdata(dt);
        // What the scripts wrote is offered to the FDM as a command; what the
        // renderer mirrored in is not (it would bounce back), but both wake the
        // listeners.
        let mut changes = self.tree.drain_changes();
        self.written
            .extend(changes.iter().map(|c| (c.path.clone(), c.value.clone())));
        // …e li si offre anche ai listener: comando **e** evento (C160).
        changes.extend(std::mem::take(&mut self.notify));
        changes.extend(std::mem::take(&mut self.external_changes));
        let mut n = self.queue_listeners(changes);
        n += self.queue_due_timers(dt);
        Ok(n)
    }

    fn take_callbacks(&mut self) -> Vec<(Value, Value, Vec<Value>)> {
        std::mem::take(&mut self.callbacks)
    }

    fn take_scripts(&mut self) -> Vec<fg_nasal::interp::PendingScript> {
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

/// The node behind a ghost. An id that does not fit is a **bug**, and it must
/// come back as `None` (a script then gets an error) instead of being truncated
/// into an index `tree.node()` would panic on.
fn node_id(v: &Value) -> Option<u32> {
    match v.ghost_id() {
        Some(g) if g.tag == NODE_TAG && g.id <= u32::MAX as u64 => Some(g.id as u32),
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
        // FG publishes its own root at startup (`fg_props.cxx`:
        // `fgSetString("/sim/fg-root", …)`), and the vendored `modules.nas`
        // concatenates it: without the node it dies on `nil` in a string context
        // before defining anything (C164). Empty = "not configured"; a viewer
        // replaces it with the real fgdata path before the aircraft's scripts.
        host.tree
            .set("/sim/fg-root", fg_props::PropValue::String("".into()));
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
    ///
    /// `search[0]` è la cartella dell'aereo (è la convenzione di ogni
    /// chiamante: la prima radice di ricerca è l'aereo). FG pubblica
    /// `/sim/aircraft-dir` **prima** di Nasal, e i file dell'aereo compongono i
    /// loro percorsi da lì (`load_modules.nas`:
    /// `getprop("/sim/aircraft-dir") ~ "/Nasal/autopilot"`): con `nil` quella
    /// concatenazione è "non-scalar in string context" e l'assistente di volo
    /// non si carica mai (C164).
    pub fn with_set_file(set_file: &Path, search: Vec<PathBuf>) -> Option<Self> {
        let mut rt = NasalRuntime::new(search.clone());
        if let Err(e) =
            rt.with_host(|_, host| load_aircraft_defaults(&mut host.tree, set_file, &search))
        {
            log::warn!("property defaults {}: {e}", set_file.display());
            return None;
        }
        // `/sim/aircraft-dir`, `/sim/aircraft` (`fg_init.cxx`) e `/sim/speed-up`
        // (`options.cxx`: `fgSetDouble("/sim/speed-up", 1.0)`): ambiente di FG,
        // non dati dell'aereo — il set-file non li contiene. `/sim/aircraft` è
        // il nome del set (`G91-R1B` da `G91-R1B-set.xml`), non della cartella:
        // `aircraft.nas` ne fa `getprop("/sim/aircraft") ~ ".xml"`.
        //
        // `/sim/speed-up` è quello che tiene in vita l'assistente di volo del
        // G91: `pilot_assistant.nas` fa `speed_up = getprop("/sim/speed-up")` e
        // poi `delta_time = (timeStep / timeStepDivisor) * speed_up`. Con `nil`
        // quella riga solleva al **secondo** giro del suo timer `singleShot`,
        // il timer non viene riarmato e la procedura di decollo resta
        // "Take off inactive" (C167).
        let dir = search.first().cloned();
        let name = set_file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .and_then(|n| n.strip_suffix("-set.xml").map(str::to_string));
        rt.tree_mut(|tree| {
            if let Some(dir) = &dir {
                if tree.get("/sim/aircraft-dir").is_none() {
                    tree.set(
                        "/sim/aircraft-dir",
                        fg_props::PropValue::String(dir.display().to_string().as_str().into()),
                    );
                }
            }
            if let Some(name) = &name
                && tree.get("/sim/aircraft").is_none()
            {
                tree.set(
                    "/sim/aircraft",
                    fg_props::PropValue::String(name.as_str().into()),
                );
            }
            if tree.get("/sim/speed-up").is_none() {
                tree.set("/sim/speed-up", fg_props::PropValue::Float(1.0));
            }
        });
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
    /// Carica il Nasal **core** di fgdata, nell'ordine di FG
    /// (`loadScriptDirectory`): prima i file di `loadpriority.xml`, poi tutti gli
    /// altri `.nas` della cartella, ognuno come modulo.
    ///
    /// `aircraft` è la cartella dell'aereo (se c'è): FG imposta `/sim/aircraft` e
    /// `/sim/aircraft-dir` **prima** di Nasal, e `aircraft.nas` li legge per
    /// comporre i percorsi (`getprop("/sim/aircraft") ~ ".xml"`); senza, quel
    /// modulo si ferma su "non-scalar in string context" e tutto ciò che ne
    /// dipende (`dynamic_view`, `emexec`, il `tyresmoke` dell'aereo) con lui.
    pub fn load_core(
        &mut self,
        fgdata: &Path,
        aircraft: Option<&Path>,
    ) -> (usize, usize, Vec<String>) {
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
        // **Proprietà d'ambiente di FG.** FG le imposta prima di ogni script
        // (`/sim/fg-root`, `/sim/fg-home`, …) e i suoi file core le leggono per
        // comporre percorsi: `modules.nas` fa
        // `getprop("/sim/fg-root") ~ "/Nasal/modules/"`, e con `nil` quella
        // concatenazione è "non-scalar in string context" (errore vero del core,
        // non un bug dei moduli). Il posto canonico di questo elenco è il futuro
        // `fg-fgdata`; per ora sta qui, accanto a chi lo consuma.
        // `FG_HOME` permette di puntare il profilo altrove: `fgdata/Nasal/`
        // **scrive** in `<fg-home>/aircraft-data/<aereo>.xml` (timer 60 s di
        // `aircraft.nas`), e per un test serve una cartella usa-e-getta invece
        // del profilo vero. Default: `$HOME/.fgfs`, come FG.
        let home = std::env::var_os("FG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".fgfs")))
            .unwrap_or_else(|| PathBuf::from("."));
        self.tree_mut(|tree| {
            let aircraft_name = aircraft
                .and_then(|a| a.file_name())
                .map(|n| n.to_string_lossy().into_owned());
            let mut props: Vec<(&str, String)> = vec![
                ("/sim/fg-root", fgdata.display().to_string()),
                ("/sim/fg-home", home.display().to_string()),
            ];
            if let Some(dir) = aircraft {
                props.push(("/sim/aircraft-dir", dir.display().to_string()));
            }
            if let Some(name) = aircraft_name {
                props.push(("/sim/aircraft", name));
            }
            for (path, value) in props {
                let had = tree.get(path).is_some();
                log::trace!("Nasal env prop {path} = {value:?} (già presente: {had})");
                if !had {
                    tree.set(path, fg_props::PropValue::String(value.as_str().into()));
                }
            }
        });

        let before_errors = self.errors.len();
        let before_ok = self.scripts_run;
        // fgdata entra fra le cartelle di ricerca (io.include "Nasal/…")
        self.search.insert(0, fgdata.to_path_buf());
        self.with_host(|_, host| host.search.insert(0, fgdata.to_path_buf()));
        // FG (`loadScriptDirectory`) dopo i file di `loadpriority.xml` carica
        // **tutti** gli altri `.nas` della cartella, in ordine deterministico
        // (alfabetico), ognuno come modulo. Sono quelli che creano i globali di
        // fgdata che gli aerei usano (`aircraft`, `multiplayer`, `gui`, …): con
        // la sola lista prioritaria mancavano, e i menù di fgdata con loro.
        let mut rest: Vec<String> = std::fs::read_dir(&nasal_dir)
            .map(|rd| {
                rd.flatten()
                    .filter_map(|e| {
                        let p = e.path();
                        (p.is_file() && p.extension().is_some_and(|x| x == "nas"))
                            .then(|| e.file_name().to_string_lossy().into_owned())
                    })
                    .collect()
            })
            .unwrap_or_default();
        rest.retain(|n| !files.contains(n));
        rest.sort();
        files.extend(rest);

        for name in &files {
            let path = nasal_dir.join(name);
            let Ok(src) = std::fs::read_to_string(&path) else {
                continue;
            };
            let module = name.trim_end_matches(".nas");
            self.run_module(&src, name, module);
            // **JS-08**: `fgdata/Nasal/io.nas` ridefinisce `readfile` in Nasal
            // su `bits.buf`/`open`/`read`, i buffer binari di `bitslib.c` che non
            // abbiamo ancora — e `std.nas` (che viene dopo) lo chiama subito con
            // `io.include`. Le nostre `io.readfile`/`io.writefile`/`io.stat` sono
            // equivalenti e in Rust: tornano a vincere **a ogni modulo**, così il
            // comportamento è quello giusto finché `bits` non esiste. Il giorno
            // in cui esiste, si toglie questo blocco (vedi
            // `docs/compat-ledger.md`, JS-08).
            if let Some(Value::Hash(io)) = self.it.globals.get("io") {
                for f in ["io.readfile", "io.writefile", "io.stat"] {
                    let short = f.rsplit('.').next().unwrap_or(f);
                    io.borrow_mut().set(
                        fg_nasal::value::Key::Str(Rc::from(short)),
                        Value::Builtin(static_name(f)),
                    );
                }
            }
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
            // Non comandi, ma i listener li devono vedere (C160).
            let dropped = host.tree.drain_changes();
            host.notify.extend(dropped);
        });
    }

    /// I cambi dell'ultimo giro (o dall'ultimo `take_written`): chi li consuma
    /// può rimandare all'FDM quelli che sono comandi.
    pub fn take_written(&mut self) -> Vec<(String, fg_props::PropValue)> {
        self.with_host(|_, host| {
            // Le scritture fatte dalle callback (timer, listener) avvengono
            // **dopo** l'ultimo `tick`: la coda va svuotata qui, altrimenti si
            // vedrebbe solo ciò che è stato scritto prima delle callback.
            let changes = host.tree.drain_changes();
            host.written
                .extend(changes.iter().map(|c| (c.path.clone(), c.value.clone())));
            // Comandi, ma in attesa del loro giro di listener (C160).
            host.notify.extend(changes);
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

    /// Hand the navigation database to the host (see [`crate::navdata`]).
    pub fn attach_navdata(&mut self, store: std::sync::Arc<crate::navdata::Store>) {
        self.with_host(|_, host| host.attach_navdata(store));
    }

    /// Esegue uno script **come modulo** (`globals.<nome>` = sue variabili).
    pub fn run_module(&mut self, src: &str, name: &str, module: &str) {
        // Con `RUST_LOG=…=trace` l'interprete tiene le ultime istruzioni: quando
        // un modulo si ferma, la riga dell'errore spesso non basta (una `~` in
        // una funzione dice poco), il percorso sì.
        if log::log_enabled!(log::Level::Trace) {
            self.it.trace_on(true);
        }
        let outcome = self.it.run_module(src, name, module);
        if log::log_enabled!(log::Level::Trace)
            && let Some(tail) = self.it.trace_tail()
        {
            let last: Vec<String> = tail
                .iter()
                .rev()
                .take(20)
                .rev()
                .map(|(src, line)| format!("{src}:{line}"))
                .collect();
            log::trace!("Nasal trace {module}: {}", last.join(" -> "));
        }
        self.it.trace_on(false);
        if let Err(e) = outcome {
            let msg = e.render();
            log::debug!("Nasal modulo {name}: {msg}");
            self.errors.push(msg);
        } else {
            self.scripts_run += 1;
        }
        self.drain_includes();
        self.take_nested_errors();
        // Diagnostica (trace): quali membri ha esportato il modulo. Risponde a
        // «dove è finito `normpath`?» (docs/backlog.md §3 punto 0) senza dover
        // indovinare, e resta utile per ogni altro modulo.
        if log::log_enabled!(log::Level::Trace)
            && let Some(Value::Hash(h)) = self.it.globals.get(module)
        {
            let keys: Vec<String> = h
                .borrow()
                .keys()
                .into_iter()
                .filter_map(|k| match k {
                    fg_nasal::value::Key::Str(s) => Some(s.to_string()),
                    fg_nasal::value::Key::Num(_) => None,
                })
                .collect();
            log::trace!(
                "Nasal modulo {module}: {} membri [{}]",
                keys.len(),
                keys.join(",")
            );
        }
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
        self.take_nested_errors();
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

    /// Percorso esistente (file **o cartella**), risolto come FG: così com'è se
    /// è assoluto, altrimenti nella cartella dell'aereo e nelle radici di
    /// ricerca. Le cartelle contano: `modules.Module.setFilePath` chiama
    /// `io.is_directory(getprop("/sim/aircraft-dir") ~ "/Nasal/autopilot")`, e
    /// con un `resolve` che accettava solo i file la risposta era 0 → il modulo
    /// dell'assistente non veniva mai caricato (C164).
    fn resolve(&self, path: &str) -> Option<PathBuf> {
        let p = Path::new(path);
        if p.is_absolute() && p.exists() {
            return Some(p.to_path_buf());
        }
        let rel = path
            .strip_prefix("Aircraft/")
            .and_then(|r| r.split_once('/'));
        for base in &self.search {
            if let Some((_, tail)) = rel {
                let c = base.join(tail);
                if c.exists() {
                    return Some(c);
                }
            }
            let c = base.join(path);
            if c.exists() {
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
            for pending in queued {
                match pending {
                    fg_nasal::interp::PendingScript::Source { name, src } => {
                        if let Err(e) = self.it.run_source(&src, &name, Vec::new()) {
                            let msg = e.render();
                            log::debug!("Nasal include {name}: {msg}");
                            self.errors.push(msg);
                        } else {
                            self.scripts_run += 1;
                        }
                    }
                    fg_nasal::interp::PendingScript::Module {
                        name,
                        src,
                        namespace,
                    } => self.run_module(&src, &name, &namespace),
                }
            }
        }
    }

    /// Errori degli script che l'host esegue **dentro** una chiamata
    /// (`io.include`, `io.load_nasal`): il chiamante Nasal ne vede solo un `0`
    /// (`!size(err)`), quindi la ragione va riportata da qui. Un modulo che non
    /// compila è un meccanismo che non parte: si dichiara, non si nasconde.
    fn take_nested_errors(&mut self) {
        for text in std::mem::take(&mut self.it.include_errors) {
            let first = text.lines().next().unwrap_or("").to_string();
            if self.reported.insert(first.clone()) {
                log::warn!("Nasal: script annidato fallito: {first}");
            }
            self.errors.push(text);
        }
    }

    /// Fa avanzare il tempo (`dt` secondi): timer e listener.
    pub fn pump(&mut self, dt: f64) -> usize {
        let fired = self.it.pump(dt).unwrap_or(0);
        self.take_nested_errors();
        // A listener or a timer that fails used to be swallowed here by
        // `unwrap_or(0)`, and it used to cancel the *other* callbacks of the same
        // turn: the aircraft's mechanism simply stopped, with nothing in the log.
        // That is how the G91 engine-start sequence died (C141).
        for text in self.it.take_callback_errors() {
            if !self.reported.insert(text.clone()) {
                continue;
            }
            // Prima riga: l'avviso. Il resto è la catena delle chiamate, che
            // dice **dove** è stato chiamato (un listener generico non basta).
            let mut lines = text.lines();
            log::warn!("Nasal: callback fallita: {}", lines.next().unwrap_or(""));
            for extra in lines {
                log::debug!("Nasal: {extra}");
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
            if node.alias.is_some() {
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
                .extend(own.iter().map(|c| (c.path.clone(), c.value.clone())));
            // …and they still wake the listeners (C160).
            host.notify.extend(own);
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
    // FG's own state group: `/orientation/*-deg`, `/position/*`, `/velocities/*`
    // and `/accelerations/*`. The aircraft's scripts read them as much as the
    // animations do (`ambient_data.nas` takes the heading from
    // `/orientation/heading-deg`, the accelerometer gauge from
    // `/accelerations/pilot-gdamped`), and a `nil` there stops the whole
    // callback (C161).
    "/orientation",
    "/position",
    "/velocities",
    "/accelerations",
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

/// The matching itself, against a rule list: the parser and the matching are
/// tested on their own rules instead of on whatever the repository happens to
/// carry (`patches.txt` holds the G91 collimator rules, C215).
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
    // `modules.nas`: the aircraft's **module loader** (`load_modules.nas`) needs
    // `modules.Module` to load `Nasal/autopilot/pilot_assistant.nas` on demand —
    // that is how the G91's pilot assistant is compiled in, and without it the
    // whole loader file stopped at its first line (C164).
    LibraryFile {
        name: "modules.nas",
        src: include_str!("../../../assets/nasal/modules.nas"),
        module: Some("modules"),
    },
    // `controls.nas`: the aircraft scripts' `controls` namespace (trim, brakes,
    // throttle; MiG-15bis `controls.trigger` at load). Without it the whole
    // aircraft script stopped before its `init_fdm` (gear properties and tyres
    // never created, C243).
    LibraryFile {
        name: "controls.nas",
        src: include_str!("../../../assets/nasal/controls.nas"),
        module: Some("controls"),
    },
    // `std.nas`: `std.Vector.new` is the first thing the G91's pilot assistant
    // does (`Nasal/autopilot/pilot_assistant.nas`), and with `std` missing the
    // whole file stopped at load — no assistant, so the "Set active/idle"
    // button had nothing behind it (C164). The files it includes
    // (`Nasal/std/{hash,string,Vector}.nas`) are [`VENDORED_INCLUDES`].
    LibraryFile {
        name: "std.nas",
        src: include_str!("../../../assets/nasal/std.nas"),
        module: Some("std"),
    },
];

/// Files of the vendored library that another vendored file `io.include`s.
///
/// `std.nas` is 24 lines and `io.include`s `Nasal/std/{hash,string,Vector}.nas`
/// by the path FGData has them: the embedded tree has no such paths on disk, so
/// `io.include` answers from here when the file is not in the search roots (an
/// installed FGData, if there is one, wins — it is FG's own data).
///
/// Keys are the paths *as the including file writes them*, values the same
/// files embedded at build time (`assets/nasal/std/`, see the README there).
const VENDORED_INCLUDES: &[(&str, &str)] = &[
    (
        "Nasal/std/hash.nas",
        include_str!("../../../assets/nasal/std/hash.nas"),
    ),
    (
        "Nasal/std/string.nas",
        include_str!("../../../assets/nasal/std/string.nas"),
    ),
    (
        "Nasal/std/Vector.nas",
        include_str!("../../../assets/nasal/std/Vector.nas"),
    ),
];

/// Source of an embedded file, matched on the path as the including script
/// writes it (leading `./` and duplicated `/` are the usual variations).
fn vendored_include(path: &str) -> Option<&'static str> {
    let normalized = path.trim_start_matches("./").replace("//", "/");
    VENDORED_INCLUDES
        .iter()
        .find(|(name, _)| *name == normalized)
        .map(|(_, src)| *src)
}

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
    if p.is_absolute() && p.exists() {
        return Some(p.to_path_buf());
    }
    let rel = path
        .strip_prefix("Aircraft/")
        .and_then(|r| r.split_once('/'));
    for base in search {
        if let Some((_, tail)) = rel {
            let c = base.join(tail);
            if c.exists() {
                return Some(c);
            }
        }
        let c = base.join(path);
        if c.exists() {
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

#[path = "nasal_io.rs"]
mod io_api;

#[path = "nasal_positioned.rs"]
mod positioned_api;

#[path = "nasal_math.rs"]
mod math_api;

use math_api::{MATH_FNS, math_call, math_module};

#[cfg(test)]
#[path = "nasal_host_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
#[path = "nasal_host_events_tests.rs"]
mod events_tests;

#[cfg(test)]
#[path = "nasal_modules_tests.rs"]
mod modules_tests;

#[cfg(test)]
#[path = "nasal_api_tests.rs"]
mod api_tests;

//! # Mechanism: what the host runs **inside** a Nasal call
//!
//! `io.include` and `io.load_nasal` are not plain host calls: FlightGear runs
//! the file *before the caller's next instruction* (`fgdata/Nasal/io.nas`). That
//! is why `modules.Module.load()` can read `globals[namespace]["main"]` right
//! after `io.load_nasal` returned, and why the G91's pilot assistant module can
//! be loaded on demand from a dialog button (C164).
//!
//! Contract:
//! - the host only **reads** the file and answers "found/not found"; it cannot
//!   run Nasal (it lives *inside* the interpreter);
//! - the interpreter executes the queued file here, in the caller's scope
//!   (`io.include`, FG's "in place") or as a module (`io.load_nasal`);
//! - `io.load_nasal`'s Nasal answer is FG's `!size(err)`, i.e. "the file ran",
//!   so it is produced **after** the execution, not by the host.
//!
//! FG reference: `fgdata/Nasal/io.nas` (`include`, `load_nasal`), `FGNasalSys`.
//!
//! Verified by: `nasal_host_tests::io_load_nasal_runs_the_file_as_a_module`,
//! `nasal_modules_tests::io_include_lands_its_vars_in_the_including_namespace`,
//! `nasal_modules_tests::the_aircraft_module_loader_loads_and_calls_main`.
//!
//! Not supported (yet): `io.nas`'s include guard (`ns["__path__"]`) is missing
//! when the vendored `io` is used, because `include` is native here; the
//! fgdata `io.nas` (with `--nasal-core`) implements it in Nasal.

use super::{Error, EvalErr, Flow, Interp, Result};
use crate::value::{Env, Value};
use std::rc::Rc;

/// Uno script che l'host chiede di eseguire prima di tornare al chiamante.
///
/// FlightGear li esegue tutti e due **dentro** la chiamata (`fgdata/Nasal/io.nas`):
/// è per questo che `modules.Module.load()` può leggere
/// `globals[namespace]["main"]` subito dopo `io.load_nasal`.
#[derive(Clone, Debug)]
pub enum PendingScript {
    /// `io.include`: il file gira **nello scope di chi include** (FG's "in
    /// place"), quindi i suoi `var` sono quelli del chiamante.
    Source { name: String, src: String },
    /// `io.load_nasal`: il file gira **come modulo**, cioè i suoi `var`
    /// diventano i membri di `globals.<namespace>` (`FGNasalSys::loadModule`).
    Module {
        name: String,
        src: String,
        namespace: String,
    },
}

impl Interp {
    /// Chiama una funzione dell'host (usata dai builtin sconosciuti).
    ///
    /// `caller_env` è lo scope in cui la chiamata è scritta: serve a
    /// `io.include`, che in FG esegue il file **in place** (i suoi `var` sono
    /// quelli di chi include), e a `caller()`.
    pub fn call_app(
        &mut self,
        name: &str,
        me: &Value,
        args: &[Value],
        caller_env: &Env,
    ) -> Result<Value> {
        let Some(host) = self.app.as_mut() else {
            return self.err(format!("undefined symbol: {name}"));
        };
        let r = host.call(name, me, args);
        // Le chiamate "immediate" dell'host (l'`initial` di `setlistener`)
        // girano **qui**, prima di tornare al chiamante Nasal.
        let immediate = host.take_immediate_calls();
        for (f, me, args) in immediate {
            if let Err(e) = self.call(&f, me, args) {
                // A listener's initial callback is its own Nasal invocation: an
                // error there is logged and must NOT abort the script that
                // registered it. `controls.nas` died on its init listener
                // (`/sim/mouse/flight-controls-sensitivity` = nil), so the
                // `controls` module was never defined and every aircraft that
                // uses it (MiG-15bis: `controls.trigger`) stopped at load.
                let origin = match &f {
                    Value::Func(func) => format!("{}:{}", func.def.src, func.def.line),
                    other => other.type_name().to_string(),
                };
                let text = match e {
                    EvalErr::Error(err) => format!("{origin}: {}", err.render()),
                    other => format!("{origin}: {other:?}"),
                };
                self.callback_errors.push(text);
            }
        }
        // `io.include`/`io.load_nasal` chiedono di eseguire un file *subito*,
        // come in FG: gli script accodati dall'host girano prima di tornare al
        // chiamante.
        let scripts = match self.app.as_mut() {
            Some(h) => h.take_scripts(),
            None => Vec::new(),
        };
        let saved_src = self.src.clone();
        // `io.load_nasal` risponde `!size(err)` in FG, cioè "il file è stato
        // eseguito": quel risultato si conosce solo **dopo** averlo eseguito,
        // quindi lo dà l'interprete e non l'host (che sa solo se il file si
        // legge). `(eseguiti, totali)`.
        let mut module_loads: Option<(usize, usize)> = None;
        for pending in scripts {
            match pending {
                PendingScript::Source { name, src } => {
                    if let Err(e) = self.run_chunk_in(&src, &name, caller_env) {
                        self.include_errors.push(e.render());
                    }
                }
                PendingScript::Module {
                    name,
                    src,
                    namespace,
                } => {
                    let counter = module_loads.get_or_insert((0, 0));
                    counter.1 += 1;
                    match self.run_module(&src, &name, &namespace) {
                        Ok(_) => counter.0 += 1,
                        Err(e) => self.include_errors.push(e.render()),
                    }
                }
            }
        }
        self.src = saved_src;
        // Un errore dell'host resta l'errore: il risultato del modulo vale solo
        // per una chiamata che è arrivata in fondo.
        if let Some((ran, total)) = module_loads
            && r.is_ok()
        {
            return Ok(Value::Num(if ran == total { 1.0 } else { 0.0 }));
        }
        match r {
            Ok(v) => Ok(v),
            Err(msg) => self.err(msg),
        }
    }

    /// Esegue un file **nello scope di chi lo include** (`io.include`).
    ///
    /// `fgdata/Nasal/io.nas` fa `call(bind(code, ns, fn), [], nil, ns)` con
    /// `ns = caller()[0]`: il file gira in place, quindi i suoi `var` sono quelli
    /// del chiamante. È così che `std.nas` ottiene `std.Vector` dai file di
    /// `Nasal/std/` che include, e senza questo `std.Vector` non esisteva
    /// (`pilot_assistant.nas` si fermava alla sua prima riga).
    pub fn run_chunk_in(&mut self, src: &str, name: &str, env: &Env) -> Result<Value> {
        let stmts = crate::parser::parse_named(src, name).map_err(|e| {
            EvalErr::Error(Box::new(Error {
                msg: e.msg,
                src: Rc::from(name),
                line: e.line,
                stack: Vec::new(),
            }))
        })?;
        let saved_src = std::mem::replace(&mut self.src, Rc::from(name));
        let result = self.exec_block(&stmts, env);
        self.src = saved_src;
        match result {
            Ok(Flow::Normal(v)) => Ok(v),
            Ok(Flow::Break(_) | Flow::Continue(_)) => self.err("break/continue fuori da un ciclo"),
            Err(EvalErr::Return(v)) => Ok(v),
            Err(e) => Err(e),
        }
    }
}

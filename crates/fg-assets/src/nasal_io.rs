//! # Mechanism: `io.*`, FlightGear's file API for the aircraft's scripts
//!
//! `io.include` brings a Nasal file in, `io.load_nasal` runs one **as a module**,
//! `io.read_properties` turns an XML file into a detached node tree
//! (`props.Node`), `io.stat`/`is_directory`/`is_file`/`exists`/`subdirectories`
//! are what the aircraft's **module loader** (`load_modules.nas`) asks before
//! including anything, and `readfile`/`writefile` are the plain text pair. FG
//! publishes `resolvepath`, `finddata`, `directory` as globals too, so they live
//! here with the same semantics.
//!
//! Contract: a path is resolved the way FG does (`NasalRuntime::resolve` — the
//! aircraft's folder, then FG's data roots; **files and folders**, because
//! `Module.setFilePath` asks `io.is_directory`), plus the files the embedded
//! library provides (`VENDORED_INCLUDES`, e.g. `std.nas`'s); a missing file is an
//! error or `nil` as FG has it, never a panic; `io.stat` returns FG's 12-field
//! vector, `size` at 7 and the type string at 11 (`iolib.c`).
//!
//! `io.include` and `io.load_nasal` do **not** run the file themselves: the host
//! only reads it, and the interpreter executes it inside the call
//! (`fg-nasal/src/host_bridge.rs`) — that is FG's order (`fgdata/Nasal/io.nas`).
//!
//! FG reference: `src/Scripting/NasalSys.cxx` (`iolib`), `fgdata/Nasal/io.nas`.
//!
//! Verified by: `nasal_host_tests::io_include_and_included_files`,
//! `nasal_modules_tests::{io_load_nasal_runs_the_file_as_a_module,
//! io_load_nasal_without_a_namespace_uses_the_file_name,
//! io_load_nasal_of_a_missing_file_answers_zero}` and the G91's module loader (C164).
//!
//! Split out of `nasal_host.rs` for ADR 0004 §3: one file per mechanism.

use super::*;

impl FgNasalHost {
    /// `io.*` and the file functions FG also publishes as globals. `None` = the
    /// name is not one of ours.
    pub(super) fn call_io(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        // La stessa closure di `call`: gli arm sono copiati verbatim.
        let sarg = |i: usize| -> Option<String> {
            args.get(i)
                .and_then(|v| v.to_str_value())
                .and_then(|v| match v {
                    Value::Str(s) => Some(s.to_string()),
                    _ => None,
                })
        };
        match name {
            "io.load_nasal" => {
                // `fgdata/Nasal/io.nas`: `load_nasal(file [, module])`, dove il
                // namespace è il secondo argomento o il nome del file senza
                // estensione. È la porta che apre il modulo dell'aereo
                // (`modules.Module.load()` → `pilot_assistant.nas`, C164).
                let path = sarg(0).ok_or("io.load_nasal(path [, module])")?;
                let module = sarg(1).unwrap_or_else(|| default_namespace(&path));
                if module.is_empty() {
                    return Err(format!("io.load_nasal: namespace vuoto per {path}"));
                }
                Ok(Value::Num(if self.io_load_nasal(&path, &module) {
                    1.0
                } else {
                    0.0
                }))
            }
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
                let Some(id) = node_id(node) else {
                    return Err("io.write_properties: serve un nodo".into());
                };
                let text = write_properties(&self.tree, id);
                std::fs::write(file, text).map_err(|e| e.to_string())?;
                Ok(Value::Num(1.0))
            }
            // `io.subdirectories(path)` (`iolib.c`, `f_subdirectories`): the
            // directory *names* under a path, which `modules.nas` uses to find
            // the modules of FGData (C164).
            // `io.is_directory` / `io.is_file` / `io.exists` (`iolib.c`): the
            // module loader checks the path before including it (C164).
            "io.is_directory" | "io.is_file" | "io.exists" => {
                let path = sarg(0).unwrap_or_default();
                let resolved = self.resolve(&path);
                let md = resolved.as_deref().and_then(|f| std::fs::metadata(f).ok());
                let ok = match name {
                    "io.is_directory" => md.as_ref().is_some_and(|m| m.is_dir()),
                    "io.is_file" => md.as_ref().is_some_and(|m| m.is_file()),
                    _ => md.is_some(),
                };
                Ok(Value::Num(if ok { 1.0 } else { 0.0 }))
            }
            "io.subdirectories" => {
                let path = sarg(0).unwrap_or_default();
                let Some(dir) = self.resolve(&path) else {
                    return Ok(Value::vec(Vec::new()));
                };
                let mut names: Vec<String> = std::fs::read_dir(&dir)
                    .map(|entries| {
                        entries
                            .flatten()
                            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                            .filter_map(|e| e.file_name().to_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                names.sort();
                Ok(Value::vec(
                    names
                        .into_iter()
                        .map(|n| Value::str(&n))
                        .collect::<Vec<_>>(),
                ))
            }
            "io.stat" => {
                let path = sarg(0).ok_or("io.stat(path)")?;
                let Some(file) = self.resolve(&path) else {
                    return Ok(Value::Nil);
                };
                let md = std::fs::metadata(&file).map_err(|e| e.to_string())?;
                // **Il vettore è quello di FG** (`iolib.c`, `f_stat`): 12
                // posizioni, con `size` a **7** e il tipo — una **stringa**
                // ("reg", "dir", …) — a **11**. `fgdata/Nasal/io.nas` legge
                // proprio `st[7]` e `st[11] == "dir"`: con un vettore corto o
                // con un altro ordine, `io.include` si ferma su "vector index
                // out of bounds" (misurato 2026-11-20).
                let ty = if md.is_dir() { "dir" } else { "reg" };
                let mut fields = vec![Value::Num(0.0); 11];
                fields[7] = Value::Num(md.len() as f64);
                fields[9] = Value::Num(
                    md.modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs_f64())
                        .unwrap_or(0.0),
                );
                fields.push(Value::str(ty));
                Ok(Value::vec(fields))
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
            other => Err(format!("call_io: {other} non è di questo meccanismo")),
        }
    }
}

impl FgNasalHost {
    /// `io.load_nasal(path, module)`: esegue il file **come modulo**, cioè i
    /// suoi `var` diventano i membri di `globals.<module>`
    /// (`FGNasalSys::loadModule`; `fgdata/Nasal/io.nas`). È così che
    /// `modules.Module.load()` compila `Nasal/autopilot/pilot_assistant.nas`
    /// su richiesta, cioè l'assistente di volo del G91 (C164).
    ///
    /// Il file si legge qui, ma ad eseguirlo è l'**interprete** (l'host non
    /// rientra in se stesso): questa funzione accoda e risponde `true` se il
    /// file si legge. Il valore di ritorno che vede il Nasal
    /// (`!size(err)` in FG) lo decide l'interprete dopo l'esecuzione, in
    /// `Interp::call_app`.
    pub(super) fn io_load_nasal(&mut self, path: &str, module: &str) -> bool {
        let Some(file) = self.resolve(path) else {
            log::warn!("Nasal: io.load_nasal: file non trovato: {path}");
            return false;
        };
        match std::fs::read_to_string(&file) {
            Ok(src) => {
                let label = file.display().to_string();
                self.scripts.push(fg_nasal::interp::PendingScript::Module {
                    name: label,
                    src,
                    namespace: module.to_string(),
                });
                true
            }
            Err(e) => {
                log::warn!("Nasal: io.load_nasal {}: {e}", file.display());
                false
            }
        }
    }
}

/// Il namespace che `io.load_nasal` prende quando non gliene si dà uno:
/// `split(".", split("/", file)[-1])[0]` in `fgdata/Nasal/io.nas`.
fn default_namespace(path: &str) -> String {
    path.rsplit('/')
        .next()
        .unwrap_or(path)
        .split('.')
        .next()
        .unwrap_or_default()
        .to_string()
}

/// Does `name` belong to this mechanism? The caller asks before calling, so the
/// arms can keep FlightGear's shape (`?` on a `Result`, `return Ok(...)`).
pub(super) fn owns(name: &str) -> bool {
    name.starts_with("io.")
        || matches!(
            name,
            "resolvepath" | "finddata" | "directory" | "maketimestamp"
        )
}

//! Funzioni native di Nasal (`simgear/nasal/lib.c`, tabella `funcs`).
//!
//! Stessi nomi, stessa semantica e stessi messaggi d'errore:
//! `size`, `keys`, `append`, `pop`, `setsize`, `subvec`, `vecindex`, `remove`,
//! `removeat`, `delete`, `int`, `num`, `str`, `streq`, `cmp`, `substr`,
//! `left`, `right`, `chr`, `contains`, `typeof`, `ghosttype`, `compile`,
//! `call`, `die`, `sprintf`, `caller`, `closure`, `find`, `split`, `rand`,
//! `bind`, `sort`, `id`, `isscalar`, `isint`, `isnum`, `isghost`, `isstr`,
//! `isvec`, `ishash`, `isfunc`, `range`.
//!
//! In più `print` (in nasal-bin è aggiunto dal programma, in FG da
//! `NasalSys`): scrive sull'uscita dell'interprete.

use std::rc::Rc;

use crate::interp::{Error, Interp, Result, equal};
use crate::num;
use crate::value::{Frame, Key, Str, Value};

/// Nomi delle funzioni native, per `typeof`/`isfunc` e per l'installazione.
pub const NAMES: &[&str] = &[
    "size",
    "keys",
    "append",
    "pop",
    "setsize",
    "subvec",
    "vecindex",
    "remove",
    "removeat",
    "delete",
    "int",
    "num",
    "str",
    "streq",
    "cmp",
    "substr",
    "left",
    "right",
    "chr",
    "contains",
    "typeof",
    "ghosttype",
    "compile",
    "call",
    "die",
    "sprintf",
    "caller",
    "closure",
    "find",
    "split",
    "rand",
    "bind",
    "sort",
    "id",
    "isscalar",
    "isint",
    "isnum",
    "isghost",
    "isstr",
    "isvec",
    "ishash",
    "isfunc",
    "range",
    "print",
];

/// Registra le native nel namespace globale.
pub fn install(it: &mut Interp) {
    let globals = it.globals.clone();
    for name in NAMES {
        let stat: &'static str = name;
        globals.define(name, Value::Builtin(stat));
    }
}

fn argerr<T>(it: &Interp, name: &str) -> Result<T> {
    it.err(format!("bad/missing argument to {name}()"))
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Nil)
}

/// `ARGERR()` di lib.c.
/// L'A/B dell'include è **provvisorio**: si legge una volta sola
/// (`FG_NASAL_INCLUDE_NS=caller`), si confrontano gli elenchi di errori, e poi
/// si tiene una sola strada (vedi `docs/backlog.md` §3 punto 0).
pub fn include_in_caller_ns() -> bool {
    static FLAG: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *FLAG.get_or_init(|| std::env::var("FG_NASAL_INCLUDE_NS").is_ok_and(|v| v == "caller"))
}

pub fn call(it: &mut Interp, name: &str, me: &Value, args: &[Value]) -> Result<Value> {
    let _ = me;
    match name {
        "print" => {
            for a in args {
                match a.to_str_value() {
                    Some(Value::Str(s)) => it.print(&s),
                    Some(Value::Num(n)) => {
                        let s = num::fromnum(n);
                        it.print(&s)
                    }
                    Some(Value::Nil) | None => {}
                    Some(other) => {
                        let s = other.to_string();
                        it.print(&s)
                    }
                }
            }
            Ok(Value::Nil)
        }
        "size" => {
            if args.is_empty() {
                return argerr(it, name);
            }
            match &args[0] {
                // Come `naStr_len`: lunghezza in **byte** (Nasal è byte-oriented)
                Value::Str(s) => Ok(Value::Num(s.len() as f64)),
                Value::Vec(v) => Ok(Value::Num(v.borrow().len() as f64)),
                Value::Hash(h) => Ok(Value::Num(h.borrow().len() as f64)),
                _ => it.err("object has no size()"),
            }
        }
        "keys" => {
            let Value::Hash(h) = arg(args, 0) else {
                return argerr(it, name);
            };
            let keys: Vec<Value> = h
                .borrow()
                .keys()
                .into_iter()
                .map(|k| k.to_value())
                .collect();
            Ok(Value::vec(keys))
        }
        "append" => {
            if args.len() < 2 {
                return argerr(it, name);
            }
            let Value::Vec(v) = &args[0] else {
                return argerr(it, name);
            };
            let mut v = v.borrow_mut();
            for a in &args[1..] {
                v.push(a.clone());
            }
            Ok(args[0].clone())
        }
        "pop" => {
            let Value::Vec(v) = arg(args, 0) else {
                return argerr(it, name);
            };
            let mut v = v.borrow_mut();
            Ok(v.pop().unwrap_or(Value::Nil))
        }
        "setsize" => {
            let (Value::Vec(v), Some(Value::Num(_))) = (arg(args, 0), args.get(1)) else {
                return argerr(it, name);
            };
            let n = it_num(&arg(args, 1))?.max(0.0) as usize;
            let mut v = v.borrow_mut();
            v.resize(n, Value::Nil);
            Ok(args[0].clone())
        }
        "subvec" => {
            if args.len() < 2 {
                return argerr(it, name);
            }
            let Value::Vec(v) = &args[0] else {
                return argerr(it, name);
            };
            let v = v.borrow();
            let start = it_num(&args[1])? as i32;
            let len = match args.get(2) {
                Some(Value::Nil) | None => None,
                Some(x) => Some(it_num(x)? as i32),
            };
            if start < 0 || start as usize > v.len() || len.is_some_and(|l| l < 0) {
                return argerr(it, name);
            }
            let len = match len {
                None => v.len() as i32 - start,
                Some(l) => l.min(v.len() as i32 - start),
            };
            Ok(Value::vec(
                v.iter()
                    .skip(start as usize)
                    .take(len as usize)
                    .cloned()
                    .collect(),
            ))
        }
        "vecindex" => {
            let (Value::Vec(v), value) = (arg(args, 0), arg(args, 1)) else {
                return Ok(Value::Nil);
            };
            let v = v.borrow();
            match v.iter().position(|x| equal(x, &value)) {
                Some(i) => Ok(Value::Num(i as f64)),
                None => Ok(Value::Nil),
            }
        }
        "remove" => {
            let (Value::Vec(v), value) = (arg(args, 0), arg(args, 1)) else {
                return argerr(it, name);
            };
            let mut v = v.borrow_mut();
            v.retain(|x| !equal(x, &value));
            Ok(args[0].clone())
        }
        "removeat" => {
            let Value::Vec(v) = arg(args, 0) else {
                return argerr(it, name);
            };
            let i = it_num(&arg(args, 1))? as i32;
            let mut v = v.borrow_mut();
            if i < 0 || i as usize >= v.len() {
                return argerr(it, name);
            }
            Ok(v.remove(i as usize))
        }
        "delete" => {
            let Value::Hash(h) = arg(args, 0) else {
                return argerr(it, name);
            };
            if let Some(k) = Key::from_value(&arg(args, 1)) {
                h.borrow_mut().remove(&k);
            }
            Ok(args[0].clone())
        }
        "int" => {
            let n = match arg(args, 0).to_num_value() {
                Some(n) => n,
                None => return Ok(Value::Nil),
            };
            Ok(Value::Num(n.trunc()))
        }
        "isint" => match arg(args, 0).to_num_value() {
            Some(n) => Ok(Value::bool(n == n.trunc())),
            None => Ok(Value::Num(0.0)),
        },
        "num" => Ok(match arg(args, 0).to_num_value() {
            Some(n) => Value::Num(n),
            None => Value::Nil,
        }),
        "isnum" => Ok(Value::bool(arg(args, 0).to_num_value().is_some())),
        "str" => {
            if args.is_empty() {
                return argerr(it, name);
            }
            Ok(args[0].to_str_value().unwrap_or(Value::Nil))
        }
        "streq" => {
            if args.len() < 2 {
                return Ok(Value::Nil);
            }
            Ok(Value::bool(match (&args[0], &args[1]) {
                (Value::Str(a), Value::Str(b)) => a == b,
                _ => false,
            }))
        }
        "cmp" => {
            let (Value::Str(a), Value::Str(b)) = (arg(args, 0), arg(args, 1)) else {
                return argerr(it, name);
            };
            let ab = a.as_bytes();
            let bb = b.as_bytes();
            let n = ab.len().min(bb.len());
            for i in 0..n {
                let d = ab[i] as i32 - bb[i] as i32;
                if d != 0 {
                    return Ok(Value::Num(if d < 0 { -1.0 } else { 1.0 }));
                }
            }
            Ok(Value::Num(if ab.len() == bb.len() {
                0.0
            } else if ab.len() < bb.len() {
                -1.0
            } else {
                1.0
            }))
        }
        "substr" => {
            let Value::Str(src) = arg(args, 0) else {
                return argerr(it, name);
            };
            let start = match args.get(1).map(|v| v.to_num_value()) {
                Some(Some(n)) => n as i32,
                _ => return argerr(it, name),
            };
            let len = match args.get(2).map(|v| v.to_num_value()) {
                Some(Some(n)) => Some(n as i32),
                Some(None) => return argerr(it, name),
                None => None,
            };
            let bytes = src.as_bytes();
            let srclen = bytes.len() as i32;
            let mut start = start;
            let mut len = len.unwrap_or(srclen - start);
            if start < 0 {
                start += srclen;
            }
            if start < 0 || start >= srclen {
                start = 0;
                len = 0;
            }
            if len < 0 {
                len = 0;
            }
            if len > srclen - start {
                len = srclen - start;
            }
            Ok(Value::str(&bytes_slice(
                bytes,
                start as usize,
                len as usize,
            )))
        }
        "left" => {
            let Value::Str(src) = arg(args, 0) else {
                return argerr(it, name);
            };
            let Some(len) = args.get(1).and_then(|v| v.to_num_value()) else {
                return argerr(it, name);
            };
            let len = (len as i32).max(0) as usize;
            Ok(Value::str(&bytes_slice(src.as_bytes(), 0, len)))
        }
        "right" => {
            let Value::Str(src) = arg(args, 0) else {
                return argerr(it, name);
            };
            let Some(len) = args.get(1).and_then(|v| v.to_num_value()) else {
                return argerr(it, name);
            };
            let bytes = src.as_bytes();
            let len = (len as i32).clamp(0, bytes.len() as i32) as usize;
            Ok(Value::str(&bytes_slice(bytes, bytes.len() - len, len)))
        }
        "chr" => {
            let Some(n) = args.first().and_then(|v| v.to_num_value()) else {
                return argerr(it, name);
            };
            Ok(Value::str(&((n as u8) as char).to_string()))
        }
        "contains" => {
            let (c, key) = (arg(args, 0), arg(args, 1));
            if c.is_nil() || key.is_nil() {
                return argerr(it, name);
            }
            match &c {
                Value::Vec(v) => Ok(Value::bool(v.borrow().iter().any(|x| equal(x, &key)))),
                Value::Hash(h) => Ok(Value::bool(match Key::from_value(&key) {
                    Some(k) => h.borrow().get(&k).is_some(),
                    None => false,
                })),
                _ => Ok(Value::Nil),
            }
        }
        "typeof" => Ok(Value::str(arg(args, 0).type_name())),
        "ghosttype" => match arg(args, 0) {
            Value::Ghost(g) => Ok(Value::str(g.tag)),
            _ => Ok(Value::Nil),
        },
        "isscalar" => Ok(Value::bool(arg(args, 0).is_scalar())),
        "isstr" => Ok(Value::bool(matches!(arg(args, 0), Value::Str(_)))),
        "isvec" => Ok(Value::bool(matches!(arg(args, 0), Value::Vec(_)))),
        "ishash" => Ok(Value::bool(matches!(arg(args, 0), Value::Hash(_)))),
        "isfunc" => Ok(Value::bool(matches!(
            arg(args, 0),
            Value::Func(_) | Value::Builtin(_)
        ))),
        "isghost" => Ok(Value::bool(matches!(arg(args, 0), Value::Ghost(_)))),
        "id" => Ok(Value::Num(match arg(args, 0) {
            Value::Vec(v) => Rc::as_ptr(&v) as usize as f64,
            Value::Hash(h) => Rc::as_ptr(&h) as usize as f64,
            Value::Func(f) => Rc::as_ptr(&f) as *const () as usize as f64,
            Value::Str(s) => Rc::as_ptr(&s) as *const () as usize as f64,
            _ => 0.0,
        })),
        "die" => {
            let v = arg(args, 0);
            let msg = match v.to_str_value() {
                Some(Value::Str(s)) => s.to_string(),
                _ => "die".to_string(),
            };
            Err(Error {
                msg,
                src: it.src.clone(),
                line: it.current_line(),
                stack: Vec::new(),
            }
            .into())
        }
        "caller" => {
            // `lib.c`: [locals, func, sorgente, riga] del chiamante
            let level = args
                .first()
                .and_then(|v| v.to_num_value())
                .unwrap_or(1.0)
                .max(0.0) as usize;
            let frames = it.call_frames();
            if level == 0 {
                return Ok(Value::Nil);
            }
            if frames.len() < level {
                // In FG c'è sempre un frame: sotto il primo c'è il contesto
                // globale, e `io.include` chiamato da uno script di primo livello
                // (`std.nas`) usa `caller()[0]` per il namespace. Restituire
                // `nil` faceva fallire `bind(code, ns, fn)` con "bad/missing
                // argument" (misurato 2026-11-20).
                let globals = it.globals.clone();
                return Ok(Value::vec(vec![
                    Value::hash(crate::value::Hash::over_frame(&globals)),
                    Value::Nil,
                    Value::Str(it.source_name()),
                    Value::Num(f64::from(it.source_line())),
                ]));
            }
            let frame = &frames[frames.len() - level];
            // `lib.c`: [namespace del chiamante (un **hash**), funzione,
            // sorgente, riga]. Il namespace è una vista sul frame (ADR 0006):
            // `io.include` ci fa `contains(caller()[0], module)`.
            Ok(Value::vec(vec![
                Value::hash(crate::value::Hash::over_frame(&frame.env)),
                frame.func.clone(),
                Value::Str(frame.src.clone()),
                Value::Num(frame.line as f64),
            ]))
        }
        "compile" => {
            // `compile(src [, file])` → funzione (`naParseCode` + bind).
            //
            // Il sorgente può arrivare come **buffer**: in FG `bits.buf(n)` è una
            // stringa mutabile (`naStr_buf`) e `io.nas` passa `readfile()`
            // direttamente a `compile`; da noi le stringhe sono immutabili, così
            // `read` riempie un vettore di byte (`bits.buf`) e qui lo si accetta.
            let src = match args.first() {
                Some(Value::Str(s)) => s.to_string(),
                Some(Value::Vec(v)) => v
                    .borrow()
                    .iter()
                    .map(|x| x.to_num_value().unwrap_or(0.0) as u8 as char)
                    .collect::<String>(),
                _ => return Ok(Value::Nil),
            };
            if src.is_empty() {
                // Un buffer vuoto è un sorgente vuoto, non un errore.
                let def = crate::ast::FuncDef {
                    src: std::rc::Rc::from("<buffer>"),
                    params: Vec::new(),
                    defaults: Vec::new(),
                    rest: None,
                    locals: std::rc::Rc::new(Vec::new()),
                    body: Vec::new(),
                    line: 0,
                };
                return Ok(Value::Func(std::rc::Rc::new(crate::value::Func {
                    def: std::rc::Rc::new(def),
                    env: it.globals.clone(),
                })));
            }
            let stmts = match crate::parser::parse(&src) {
                Ok(s) => s,
                Err(e) => {
                    return it.err(format!("Parse error: {} at line {}", e.msg, e.line));
                }
            };
            let def = crate::ast::FuncDef {
                src: std::rc::Rc::from("<nasal>"),
                params: Vec::new(),
                defaults: Vec::new(),
                rest: None,
                locals: std::rc::Rc::new(Vec::new()),
                body: stmts,
                line: 0,
            };
            Ok(Value::Func(Rc::new(crate::value::Func {
                def: Rc::new(def),
                env: it.globals.clone(),
            })))
        }
        "call" => {
            // `call(f, vettore_argomenti, me, namespace)` — `simgear/nasal/lib.c`
            // `f_call`: il **secondo** argomento è il vettore degli argomenti
            // (non uno di essi), il terzo è `me` (hash o ghost) e il quarto un
            // namespace in più. `props.nas` fa
            // `call(props.globals.getNode, arg, props.globals)`: con la
            // convenzione sbagliata `me` arrivava `nil` e il `props.Node` di
            // fgdata moriva su `me._g` (misurato 2026-11-20).
            let f = arg(args, 0);
            let callargs: Vec<Value> = match arg(args, 1) {
                Value::Vec(v) => v.borrow().clone(),
                Value::Nil => Vec::new(),
                _ => return argerr(it, name),
            };
            let callme = match arg(args, 2) {
                v @ (Value::Hash(_) | Value::Ghost(_)) => v.clone(),
                _ => Value::Nil,
            };
            let ns = match arg(args, 3) {
                v @ Value::Hash(_) => Some(v.clone()),
                _ => None,
            };
            it.call_with_ns(&f, callme, callargs, ns)
        }
        "closure" => {
            // `closure(f)` in Nasal restituisce la funzione stessa
            Ok(arg(args, 0))
        }
        "bind" => {
            // A/B (provvisorio, `docs/backlog.md` §3 punto 0): `FG_NASAL_INCLUDE_NS=caller`
            // fa girare il file incluso nel namespace di chi include
            // (`func->namespace = hash`, `code.c::naCall`).
            if include_in_caller_ns()
                && let Some(Value::Hash(h)) = args.get(1)
                && let Some(env) = h.borrow().frame_env()
                && let Some(Value::Func(f)) = args.first()
            {
                return Ok(Value::Func(std::rc::Rc::new(crate::value::Func {
                    def: f.def.clone(),
                    env,
                })));
            }
            // Diagnosi: `io.nas` fa `bind(code, ns, fn)`; quando uno dei tre non
            // è del tipo giusto, `ARGERR` da solo non dice quale (e questo
            // chiamante non si può vedere dallo stack).
            if args.len() < 2
                || !matches!(args[0], Value::Func(_))
                || !matches!(args[1], Value::Hash(_))
            {
                return it.err(format!(
                    "bad/missing argument to bind(): code={}, ns={}",
                    args.first().map(|v| v.type_name()).unwrap_or("none"),
                    args.get(1).map(|v| v.type_name()).unwrap_or("none"),
                ));
            }
            // `bind(f, hash)`: stessa funzione con un namespace in più.
            //
            // NOTA (2026-11-20): la versione "la funzione gira **dentro** la
            // vista del frame" (che sarebbe `func->namespace = hash`) è stata
            // provata e **riavvolta**: `io.include` finiva per far atterrare i
            // `var` del file incluso nel namespace di chi include (`std`)
            // invece che nel suo (`string`), e `string.normpath` spariva. La
            // semantica esatta di `io.include` (chi possiede i `var` del file
            // incluso) è da chiarire con una prova dedicata — vedi
            // `docs/backlog.md` §3.
            let (Value::Func(f), Value::Hash(h)) = (arg(args, 0), arg(args, 1)) else {
                return argerr(it, name);
            };
            let env = Frame::func_frame(&f.env.clone(), f.def.locals.clone(), f.def.locals.len());
            for (k, v) in h.borrow().iter() {
                let name: Str = match k {
                    Key::Str(s) => s.clone(),
                    Key::Num(bits) => Str::from(num::fromnum(f64::from_bits(bits))),
                };
                env.vars.insert(name, v.clone());
            }
            Ok(Value::Func(Rc::new(crate::value::Func {
                def: f.def.clone(),
                env,
            })))
        }
        "find" => {
            // lib.c: `find(ago, pagliaio, inizio)` — ago per primo!
            let Value::Str(needle_str) = arg(args, 0) else {
                return argerr(it, name);
            };
            let Value::Str(hay_str) = arg(args, 1) else {
                return argerr(it, name);
            };
            let (sub, s) = (needle_str, hay_str);
            let start = args
                .get(2)
                .and_then(|v| v.to_num_value())
                .map(|n| n as i32)
                .unwrap_or(0);
            // `find()` di lib.c: -1 quando non c'è
            let hay = s.as_bytes();
            let needle = sub.as_bytes();
            if needle.is_empty() {
                return Ok(Value::Num(0.0));
            }
            let mut found = -1.0;
            let mut i = start.max(0) as usize;
            while i + needle.len() <= hay.len() {
                if &hay[i..i + needle.len()] == needle {
                    found = i as f64;
                    break;
                }
                i += 1;
            }
            Ok(Value::Num(found))
        }
        "split" => {
            // Attenzione all'ordine di lib.c: `split(delimitatore, stringa)`.
            let Value::Str(delim) = arg(args, 0) else {
                return argerr(it, name);
            };
            let Value::Str(src) = arg(args, 1) else {
                return argerr(it, name);
            };
            let bytes = src.as_bytes();
            let dl = delim.as_bytes();
            let mut out: Vec<Value> = Vec::new();
            if dl.is_empty() {
                for b in bytes {
                    out.push(Value::str(&(*b as char).to_string()));
                }
                return Ok(Value::vec(out));
            }
            let mut start = 0usize;
            let mut i = 0usize;
            while i + dl.len() <= bytes.len() {
                if &bytes[i..i + dl.len()] == dl {
                    out.push(Value::str(&bytes_slice(bytes, start, i - start)));
                    i += dl.len();
                    start = i;
                } else {
                    i += 1;
                }
            }
            out.push(Value::str(&bytes_slice(bytes, start, bytes.len() - start)));
            Ok(Value::vec(out))
        }
        "rand" => Ok(Value::Num(it.rand())),
        "sort" => {
            // `sort(vettore, funzione)`: nuovo vettore ordinato con il
            // comparatore Nasal (negativo/zero/positivo), come lib.c.
            let Value::Vec(v) = arg(args, 0) else {
                return argerr(it, name);
            };
            let f = arg(args, 1);
            if !matches!(f, Value::Func(_) | Value::Builtin(_)) {
                return argerr(it, name);
            }
            let mut items = v.borrow().clone();
            // insertion sort stabile: i comparatori Nasal possono essere
            // costosi ma i vettori degli aerei sono piccoli
            for i in 1..items.len() {
                let mut j = i;
                while j > 0 {
                    let c =
                        it.call(&f, Value::Nil, vec![items[j - 1].clone(), items[j].clone()])?;
                    if c.to_num_value().unwrap_or(0.0) <= 0.0 {
                        break;
                    }
                    items.swap(j - 1, j);
                    j -= 1;
                }
            }
            Ok(Value::vec(items))
        }
        "range" => {
            let n = args.len();
            let (start, end, step) = match n {
                0 => return argerr(it, name),
                1 => (0i64, it_num(&args[0])? as i64, 1i64),
                2 => (it_num(&args[0])? as i64, it_num(&args[1])? as i64, 1),
                _ => (
                    it_num(&args[0])? as i64,
                    it_num(&args[1])? as i64,
                    it_num(&args[2])? as i64,
                ),
            };
            let mut out = Vec::new();
            if step != 0 {
                let mut i = start;
                while (step > 0 && i < end) || (step < 0 && i > end) {
                    out.push(Value::Num(i as f64));
                    i += step;
                }
            }
            Ok(Value::vec(out))
        }
        "sprintf" => {
            let Some(Value::Str(fmt)) = args.first().and_then(|v| v.to_str_value()) else {
                return it.err("bad format string in sprintf()");
            };
            match format(&fmt, &args[1..]) {
                Ok(s) => Ok(Value::str(&s)),
                Err(e) => it.err(e),
            }
        }
        // Non è una funzione della libreria standard: la fornisce l'app
        // (`setprop`, `getprop`, `io.include`, `Timer.start`, …).
        other => it.call_app(other, me, args),
    }
}

fn it_num(v: &Value) -> Result<f64> {
    v.to_num_value().ok_or_else(|| {
        Error {
            msg: "non-numeric value".into(),
            src: Rc::from("<builtin>"),
            line: 0,
            stack: Vec::new(),
        }
        .into()
    })
}

/// `sprintf` di Nasal: sottinsieme di `printf` C.
///
/// Supporta `%[flag][larghezza][.precisione]T` con `T` in `sdiouxXeEfgGc%`.
/// `%g` usa le regole di C (6 cifre significative, esponente se < -4 o >= 6).
fn format(fmt: &str, args: &[Value]) -> std::result::Result<String, String> {
    let mut out = String::new();
    let mut chars = fmt.chars().peekable();
    let mut argi = 0usize;
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let mut flags = String::new();
        while let Some(&f) = chars.peek() {
            if "-+ 0".contains(f) {
                flags.push(f);
                chars.next();
            } else {
                break;
            }
        }
        let mut width = String::new();
        while let Some(&f) = chars.peek() {
            if f.is_ascii_digit() {
                width.push(f);
                chars.next();
            } else {
                break;
            }
        }
        let mut prec: Option<usize> = None;
        if chars.peek() == Some(&'.') {
            chars.next();
            let mut p = String::new();
            while let Some(&f) = chars.peek() {
                if f.is_ascii_digit() {
                    p.push(f);
                    chars.next();
                } else {
                    break;
                }
            }
            prec = Some(p.parse().unwrap_or(0));
        }
        let conv = chars.next().ok_or("formato troncato in sprintf()")?;
        if conv == '%' {
            out.push('%');
            continue;
        }
        let a = args.get(argi).cloned().unwrap_or(Value::Nil);
        argi += 1;
        let w: usize = width.parse().unwrap_or(0);
        let pad = |s: String, numeric: bool| -> String {
            if s.len() >= w {
                return s;
            }
            let fill = if numeric && flags.contains('0') {
                '0'
            } else {
                ' '
            };
            let mut p = String::new();
            for _ in 0..(w - s.len()) {
                p.push(fill);
            }
            if flags.contains('-') {
                format!("{s}{p}")
            } else if fill == '0' && (s.starts_with('-') || s.starts_with('+')) {
                format!("{}{}{}", &s[..1], p, &s[1..])
            } else {
                format!("{p}{s}")
            }
        };
        let text = match conv {
            's' => {
                let s = match a.to_str_value() {
                    Some(Value::Str(s)) => s.to_string(),
                    _ => "nil".to_string(),
                };
                let s = match prec {
                    Some(p) => s.chars().take(p).collect(),
                    None => s,
                };
                pad(s, false)
            }
            'd' | 'i' => {
                let Some(n) = a.to_num_value() else {
                    out.push_str("nil");
                    continue;
                };
                let mut s = (n as i64).to_string();
                if flags.contains('+') && n >= 0.0 {
                    s.insert(0, '+');
                }
                pad(s, true)
            }
            'c' => {
                let Some(n) = a.to_num_value() else {
                    out.push_str("nil");
                    continue;
                };
                pad(((n as u8) as char).to_string(), false)
            }
            'o' => pad(
                format!("{:o}", a.to_num_value().unwrap_or(0.0) as u32),
                true,
            ),
            'u' => pad(format!("{}", a.to_num_value().unwrap_or(0.0) as u32), true),
            'x' => pad(
                format!("{:x}", a.to_num_value().unwrap_or(0.0) as u32),
                true,
            ),
            'X' => pad(
                format!("{:X}", a.to_num_value().unwrap_or(0.0) as u32),
                true,
            ),
            'f' | 'F' => {
                let Some(n) = a.to_num_value() else {
                    out.push_str("nil");
                    continue;
                };
                let p = prec.unwrap_or(6);
                let mut s = format!("{n:.p$}");
                if flags.contains('+') && n >= 0.0 {
                    s.insert(0, '+');
                }
                pad(s, true)
            }
            'e' | 'E' => {
                let Some(n) = a.to_num_value() else {
                    out.push_str("nil");
                    continue;
                };
                let p = prec.unwrap_or(6);
                let mut s = format!("{n:.p$e}");
                if conv == 'E' {
                    s = s.to_uppercase();
                }
                pad(s, true)
            }
            'g' | 'G' => {
                let Some(n) = a.to_num_value() else {
                    out.push_str("nil");
                    continue;
                };
                let p = prec.unwrap_or(6).max(1);
                let s = format_g(n, p, conv == 'G');
                pad(s, true)
            }
            other => return Err(format!("invalid sprintf format type: {other}")),
        };
        out.push_str(&text);
    }
    Ok(out)
}

/// `%g` come in C: 6 cifre significative, esponente se exp < -4 o >= precisione.
fn format_g(n: f64, prec: usize, upper: bool) -> String {
    if n == 0.0 {
        return "0".to_string();
    }
    let exp = n.abs().log10().floor() as i32;
    if exp < -4 || exp >= prec as i32 {
        let mut s = format!("{:.*e}", prec.saturating_sub(1), n);
        // C stampa l'esponente con almeno due cifre: 1e-07
        if let Some(pos) = s.find('e') {
            let (m, e) = s.split_at(pos);
            let e = &e[1..];
            let (sign, digits) = e.split_at(1);
            s = format!("{m}e{sign}{digits:0>2}");
        }
        if upper { s.to_uppercase() } else { s }
    } else {
        let decimals = (prec as i32 - 1 - exp).max(0) as usize;
        let s = format!("{n:.decimals$}");
        // toglie gli zeri finali (come %g)
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    }
}

/// Sottostringa per byte (Nasal indicizza i byte, non i caratteri).
fn bytes_slice(b: &[u8], start: usize, len: usize) -> String {
    let end = (start + len).min(b.len());
    if start >= end {
        return String::new();
    }
    String::from_utf8_lossy(&b[start..end]).into_owned()
}

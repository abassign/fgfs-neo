//! Interprete **Nasal** in Rust — porting di `simgear/nasal`.
//!
//! Nasal è il linguaggio di scripting degli aerei di FlightGear: i modelli lo
//! usano per tutto ciò che *regola* la presentazione (livree, parti mostrate o
//! nascoste, strumenti, luci, carichi). Il renderer Rust non può quindi
//! limitarsi a leggere `<animation>`: deve eseguire gli stessi script che in FG
//! decidono i valori delle proprietà.
//!
//! Moduli:
//! - [`lexer`] — tokenizzatore (`lex.c`);
//! - [`parser`] — AST con la precedenza di Nasal (`parse.c`);
//! - [`ast`] — nodi;
//! - [`interp`] — valutatore con la semantica di `code.c`;
//! - [`builtins`] — libreria standard (`lib.c`);
//! - [`value`] — valori e namespace (chiusure per riferimento);
//! - [`num`] — formattazione numerica identica a `string.c`.
//!
//! Differenze note rispetto al C (documentate in `docs/nasal-rust.md`):
//! - niente garbage collector: si usano `Rc`/`RefCell` (i cicli restano);
//! - le chiusure compilate diventano `Rc` sull'AST, non byte-code;
//! - l'ordine di `keys()` su un hash è di inserimento (in FG dipende dalla
//!   tabella hash, quindi non è un contratto);
//! - `caller()` restituisce un vettore vuoto (in FG serve al debug).

pub mod ast;
pub mod builtins;
pub mod interp;
pub mod lexer;
pub mod num;
pub mod parser;
pub mod value;

pub use interp::{Error, EvalErr, Host, Interp};
pub use value::{Env, Frame, Value};

/// Esegue un sorgente Nasal e restituisce il valore dell'ultima espressione
/// di `return` (o `nil`), più l'uscita di `print`.
pub fn run_source(src: &str, name: &str, args: Vec<Value>) -> Result<(Value, String), Error> {
    let mut it = Interp::new();
    match it.run_source(src, name, args) {
        Ok(v) => Ok((v, it.out)),
        Err(EvalErr::Error(e)) => Err(*e),
        Err(EvalErr::Return(_)) => Ok((Value::Nil, it.out)),
    }
}

/// Parsa un sorgente senza eseguirlo (utile per validare i `.nas` degli aerei).
pub fn parse(src: &str) -> Result<Vec<ast::Stmt>, parser::ParseError> {
    parser::parse(src)
}

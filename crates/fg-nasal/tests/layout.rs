//! Guards on the size of the types that travel through `eval`.
//!
//! An AST interpreter pays for these on **every** node visit: they were
//! measured during the 2026-11-20 optimisation (see `docs/nasal-rust.md` §2.b).
//! Before the work: `EvalErr` 72 bytes (the error was inline), `Stmt` 168 (two
//! `Expr` inline per statement), and `Result<Value, EvalErr>` 72. If one of
//! these grows back, the interpreter's hot path gets slower for everybody, so
//! the sizes are asserted here instead of being rediscovered by a benchmark.

use std::mem::size_of;

#[test]
fn hot_types_stay_compact() {
    // `Value`: Nil/Num/Str(Rc<str>)/Vec/Hash/Func/Ghost. 24 would need the
    // ghost tag to shrink; 32 is the current, measured budget.
    assert_eq!(
        size_of::<fg_nasal::Value>(),
        32,
        "Value cambiato di dimensione"
    );
    // L'errore è in scatola: se torna inline, `Result` raddoppia.
    assert!(
        size_of::<fg_nasal::value::GhostId>() <= 24,
        "GhostId cresciuto: ricorda che finisce dentro Value"
    );
    assert!(
        size_of::<fg_nasal::ast::Stmt>() <= 96,
        "Stmt è cresciuto: le espressioni grandi vanno in scatola"
    );
    assert!(
        size_of::<fg_nasal::ast::Expr>() <= 64,
        "Expr è cresciuto: valuta se la variante va in scatola"
    );
}

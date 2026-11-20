//! AST di Nasal.
//!
//! FG compila l'albero dei token in byte-code (`codegen.c`) e lo esegue in una
//! VM (`code.c`). Qui l'albero resta un AST e viene valutato direttamente: la
//! **semantica** è quella di `code.c` (boolify/numify/stringify, scope per
//! chiamata, `~` che concatena vettori), la rappresentazione è diversa.

use std::rc::Rc;

use crate::value::Str;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    /// `~` concatenazione (stringhe, o vettori vettori)
    Cat,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
    BitAnd,
    BitOr,
    BitXor,
    /// `??`: se a sinistra è nil, vale la destra
    NullChain,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
    BitNeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Cat,
    BitAnd,
    BitOr,
    BitXor,
}

/// Destinazione di un'assegnazione (`genLValue` di codegen.c).
#[derive(Clone, Debug)]
pub enum LValue {
    /// `x = …` (simbolo, ricerca nella catena degli scope)
    Symbol(Str),
    /// `var x = …` (definisce nel namespace locale)
    Local(Str),
    /// `x = …` dove `x` è un **locale noto al parse**: accesso diretto allo
    /// slot del frame, senza confronto di nomi (l'`OP_SETLOCAL` del C).
    Slot(u16),
    /// `a.b = …`
    Member(Box<Expr>, Str),
    /// `a[i] = …`
    Index(Box<Expr>, Box<Expr>),
    /// `(a, b) = …`: assegnazione multipla (vettore da spacchettare)
    Tuple(Vec<LValue>),
}

/// Destinazione di una `var`: un nome o un vettore da spacchettare
/// (`var (a, b) = …`, `OP_UNPACK` in code.c).
#[derive(Clone, Debug)]
pub enum VarBinding {
    One(Str),
    Unpack(Vec<Str>),
}

#[derive(Clone, Debug)]
pub enum Expr {
    Nil,
    True,
    False,
    Num(f64),
    Str(Str),
    Vec(Vec<Expr>),
    /// Un'istruzione in posizione di espressione. In Nasal i cicli **sono**
    /// espressioni e valgono nil (`codegen.c`: "Leave something on the stack"):
    /// `var x = foreach (…) …;` è legale, e `weather_scenario.nas` lo usa.
    Stmt(Box<Stmt>),
    /// Più espressioni in fila, vale l'ultima. Serve a `var x -= 1`, che in
    /// Nasal è "dichiara x" seguito da `x -= 1` (il C lo accetta e fallisce a
    /// runtime con "undefined symbol": è quello che facciamo anche noi).
    Seq(Vec<Expr>),
    /// `{ chiave: valore, "stringa": valore }`
    Hash(Vec<(Str, Expr)>),
    Var(Str),
    /// Variabile **locale** del frame corrente, risolta al parse: indice nello
    /// slot array della chiamata.
    Local(u16),
    /// `me` (oggetto della chiamata di metodo)
    Me,
    /// `arg` (vettore degli argomenti della chiamata)
    Arg,
    Func(Rc<FuncDef>),
    /// `var x`, `var x = e`, `var (a, b) = e` **come espressione**: definisce
    /// nel namespace locale e vale il valore assegnato. In Nasal `var` è un
    /// operatore di prefisso (è così che si usa in `if ((var x = f()) != nil)`).
    VarDecl(VarBinding, Option<Box<Expr>>),
    /// `return [expr]` in posizione di espressione: serve a `a or return;`,
    /// molto usato negli script degli aerei.
    Return(Option<Box<Expr>>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Assign(AssignOp, LValue, Box<Expr>),
    /// `cond ? a : b`
    Ternary(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `a.b` / `a?.b`
    Member(Box<Expr>, Str, bool),
    /// `a[i]`
    Index(Box<Expr>, Box<Expr>),
    /// `a[i:j]`
    Slice(Box<Expr>, Option<Box<Expr>>, Option<Box<Expr>>),
    Call(Box<Expr>, Vec<Expr>),
    /// `a.method(…)`: come `Call`, ma con `me` = `a`
    MethodCall(Box<Expr>, Str, Vec<Expr>),
    /// `f(nome: valore, …)`: in Nasal gli argomenti con nome diventano un
    /// **hash** che fa da namespace della chiamata (`OP_FCALLH`).
    NamedCall(Box<Expr>, Vec<(Str, Expr)>),
    /// `a.m(nome: valore, …)`
    NamedMethodCall(Box<Expr>, Str, Vec<(Str, Expr)>),
}

/// Definizione di funzione (`func(a, b = 1, ...rest) { … }`).
#[derive(Debug)]
pub struct FuncDef {
    /// File (o etichetta) in cui la funzione è definita: senza, un errore dentro
    /// un listener/timer dice solo "<set-script>", che non aiuta nessuno.
    pub src: std::rc::Rc<str>,
    pub params: Vec<Str>,
    /// Valori di default per parametro (indice allineato a `params`).
    pub defaults: Vec<Option<Expr>>,
    /// Parametro variadico finale (`...rest`).
    pub rest: Option<Str>,
    /// Nomi dei locali **in ordine di slot**: parametri prima, poi i `var` in
    /// ordine di dichiarazione. Un nome è risolvibile staticamente solo dopo il
    /// suo `var` (verificato con l'oracolo: `print(x); var x = 1;` dà
    /// "undefined symbol: x"), e solo dentro la funzione che lo dichiara: le
    /// chiusure interne usano il percorso dinamico e trovano il locale del
    /// frame esterno tramite questa tabella.
    pub locals: std::rc::Rc<Vec<Str>>,
    pub body: Vec<Stmt>,
    pub line: u32,
}

/// Un'istruzione.
///
/// Le espressioni "grandi" sono **in scatola**: `Stmt` si era gonfiata a 168
/// byte (due `Expr` inline da 56 + il resto) e un blocco è un `Vec<Stmt>`, cioè
/// 168 byte per istruzione attraversati a ogni `exec`. Con le scatole sta in 56
/// e la camminata resta in cache (misura: `scripts/nasal-bench.sh`).
#[derive(Clone, Debug)]
pub enum Stmt {
    Expr(Box<Expr>, u32),
    /// `var a = 1, b;`
    Var(Vec<(Str, Option<Box<Expr>>)>, u32),
    /// `if (…) … elsif (…) … else …`
    If(Vec<(Box<Expr>, Vec<Stmt>)>, Option<Vec<Stmt>>, u32),
    While(Box<Expr>, Vec<Stmt>, Option<Str>, u32),
    /// `for (init; cond; incr) body`, con l'etichetta opzionale del ciclo
    For(
        Option<Box<Stmt>>,
        Option<Box<Expr>>,
        Option<Box<Expr>>,
        Vec<Stmt>,
        Option<Str>,
        u32,
    ),
    /// `foreach (elem; iterabile) body`
    Foreach(LValue, Box<Expr>, Vec<Stmt>, Option<Str>, u32),
    /// `forindex (i; iterabile) body`
    ForIndex(LValue, Box<Expr>, Vec<Stmt>, Option<Str>, u32),
    Return(Option<Box<Expr>>, u32),
    Break(Option<Str>, u32),
    Continue(Option<Str>, u32),
    Block(Vec<Stmt>),
}

impl Stmt {
    pub fn line(&self) -> u32 {
        match self {
            Stmt::Expr(_, l)
            | Stmt::Var(_, l)
            | Stmt::If(_, _, l)
            | Stmt::While(_, _, _, l)
            | Stmt::For(_, _, _, _, _, l)
            | Stmt::Foreach(_, _, _, _, l)
            | Stmt::ForIndex(_, _, _, _, l)
            | Stmt::Return(_, l)
            | Stmt::Break(_, l)
            | Stmt::Continue(_, l) => *l,
            Stmt::Block(_) => 0,
        }
    }
}

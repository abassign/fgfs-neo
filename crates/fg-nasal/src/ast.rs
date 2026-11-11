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
    /// `{ chiave: valore, "stringa": valore }`
    Hash(Vec<(Str, Expr)>),
    Var(Str),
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
    pub body: Vec<Stmt>,
    pub line: u32,
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Expr(Expr, u32),
    /// `var a = 1, b;`
    Var(Vec<(Str, Option<Expr>)>, u32),
    /// `if (…) … elsif (…) … else …`
    If(Vec<(Expr, Vec<Stmt>)>, Option<Vec<Stmt>>, u32),
    While(Expr, Vec<Stmt>, u32),
    /// `for (init; cond; incr) body`
    For(
        Option<Box<Stmt>>,
        Option<Expr>,
        Option<Expr>,
        Vec<Stmt>,
        u32,
    ),
    /// `foreach (elem; iterabile) body`
    Foreach(LValue, Expr, Vec<Stmt>, Option<Str>, u32),
    /// `forindex (i; iterabile) body`
    ForIndex(LValue, Expr, Vec<Stmt>, Option<Str>, u32),
    Return(Option<Expr>, u32),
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
            | Stmt::While(_, _, l)
            | Stmt::For(_, _, _, _, l)
            | Stmt::Foreach(_, _, _, _, l)
            | Stmt::ForIndex(_, _, _, _, l)
            | Stmt::Return(_, l)
            | Stmt::Break(_, l)
            | Stmt::Continue(_, l) => *l,
            Stmt::Block(_) => 0,
        }
    }
}

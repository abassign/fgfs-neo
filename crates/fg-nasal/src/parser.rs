//! Parser Nasal (discendente ricorsivo).
//!
//! La grammatica e la **precedenza degli operatori** sono quelle di
//! `simgear/nasal/parse.c` (tabella `PRECEDENCE`), dalla più lasca alla più
//! stretta:
//!
//! ```text
//! ; ,  →  …  →  return/break/continue  →  = += …  →  ? :  →  ??  →  var
//! →  |  →  ^  →  &  →  or  →  and  →  == !=  →  < <= > >=  →  + - ~  →  * /
//! →  unari - ! ~  →  postfissi ( [ .   →  primari
//! ```
//!
//! Nota: in Nasal `or`/`and` legano **più stretto** dei bit a bit, e `~` è
//! concatenazione in forma binaria ma negazione bit a bit in forma unaria.

use std::rc::Rc;

use crate::ast::*;
use crate::lexer::{Tok, Token, lex};
use crate::value::Str;

#[derive(Debug)]
pub struct ParseError {
    pub msg: String,
    pub line: u32,
}

type PResult<T> = Result<T, ParseError>;

struct Parser {
    /// Nome del sorgente, copiato in ogni `FuncDef` (per i messaggi d'errore).
    name: std::rc::Rc<str>,
    toks: Vec<Token>,
    pos: usize,
    /// Tabella dei locali per funzione in corso di parsing: un nome è visibile
    /// **solo dopo** il suo `var` (oracolo: `print(x); var x = 1;` è
    /// "undefined symbol"), quindi si aggiunge mentre si scende.
    scopes: Vec<Vec<Str>>,
}

/// Argomenti di una chiamata: posizionali e/o con nome (`nome: valore`).
type CallArgs = (Vec<Expr>, Vec<(Str, Expr)>);

/// Parsa un sorgente Nasal in una lista di istruzioni.
pub fn parse(src: &str) -> PResult<Vec<Stmt>> {
    parse_named(src, "<script>")
}

/// Come [`parse`], ma le funzioni ricordano **da dove** vengono (`run_source`
/// passa il nome del file): è ciò che rende leggibile l'errore di una callback.
pub fn parse_named(src: &str, name: &str) -> PResult<Vec<Stmt>> {
    let toks = lex(src).map_err(|e| ParseError {
        msg: e.msg,
        line: e.line,
    })?;
    let mut p = Parser {
        name: std::rc::Rc::from(name),
        toks,
        pos: 0,
        scopes: vec![Vec::new()],
    };
    let mut out = Vec::new();
    while !p.at(&Tok::Eof) {
        if p.eat(&Tok::Semi) {
            continue;
        }
        out.push(p.statement()?);
        // separatori facoltativi
        while p.eat(&Tok::Semi) {}
    }
    Ok(out)
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    fn line(&self) -> u32 {
        self.toks[self.pos.min(self.toks.len() - 1)].line
    }

    fn advance(&mut self) -> Token {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    /// `{ nome : … }` / `{ "s" : … }` / `{ 1 : … }` = tabella.
    /// In Nasal `{` è ambiguo: blocco in posizione di istruzione, tabella in
    /// posizione di espressione; il discriminante è la `:` dopo la chiave.
    fn starts_hash_literal(&self) -> bool {
        let key_ok = matches!(
            self.toks[self.pos + 1].tok,
            Tok::Sym(_) | Tok::Str(_) | Tok::Num(_)
        );
        key_ok && self.toks[(self.pos + 2).min(self.toks.len() - 1)].tok == Tok::Colon
    }

    /// Vero se il token corrente può iniziare un'istruzione (per distinguere
    /// `func(p)` **senza corpo** da `func(p) <istruzione>`).
    fn starts_statement(&self) -> bool {
        !matches!(
            self.peek(),
            Tok::Comma | Tok::RBrace | Tok::RPar | Tok::Semi | Tok::Eof | Tok::Colon
        ) && !self.at(&Tok::RBracket)
    }

    fn at(&self, t: &Tok) -> bool {
        self.peek() == t
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.at(t) {
            self.advance();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, t: Tok, what: &str) -> PResult<()> {
        if self.at(&t) {
            self.advance();
            Ok(())
        } else {
            Err(ParseError {
                msg: format!("atteso {what}, trovato {:?}", self.peek()),
                line: self.line(),
            })
        }
    }

    fn symbol(&mut self) -> PResult<Str> {
        match self.peek().clone() {
            Tok::Sym(s) => {
                self.advance();
                Ok(s)
            }
            other => Err(ParseError {
                msg: format!("atteso un simbolo, trovato {other:?}"),
                line: self.line(),
            }),
        }
    }

    /// Una istruzione (eventualmente un blocco `{ … }`).
    fn statement(&mut self) -> PResult<Stmt> {
        let line = self.line();
        match self.peek().clone() {
            // `{ nome: … }` a inizio istruzione è una tabella, non un blocco
            Tok::LBrace if self.starts_hash_literal() => {
                Ok(Stmt::Expr(Box::new(self.expr()?), line))
            }
            Tok::LBrace => Ok(Stmt::Block(self.block()?)),
            Tok::Var => self.var_decl(),
            Tok::If => self.if_stmt(),
            Tok::While => {
                self.advance();
                self.expect(Tok::LPar, "'(' dopo while")?;
                // `while (ETICHETTA; cond)`: il C lo accetta (codegen.c,
                // genWhile: due parti separate da `;` = etichetta + condizione)
                // e `fgdata/Nasal/tanker.nas` lo usa.
                let label = if matches!(self.peek(), Tok::Sym(_)) && self.head_has_semis(1) {
                    let name = self.symbol()?;
                    self.expect(Tok::Semi, "';' dopo l'etichetta del ciclo")?;
                    Some(name)
                } else {
                    None
                };
                let cond = Box::new(self.expr()?);
                self.expect(Tok::RPar, "')'")?;
                let body = self.body()?;
                Ok(Stmt::While(cond, body, label, line))
            }
            Tok::For => self.for_stmt(),
            Tok::Foreach | Tok::Forindex => self.foreach_stmt(),
            Tok::Return => {
                self.advance();
                let value = if self.at(&Tok::Semi) || self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
                    None
                } else {
                    Some(Box::new(self.expr()?))
                };
                Ok(Stmt::Return(value, line))
            }
            Tok::Break => {
                self.advance();
                let label = self.optional_label();
                Ok(Stmt::Break(label, line))
            }
            Tok::Continue => {
                self.advance();
                let label = self.optional_label();
                Ok(Stmt::Continue(label, line))
            }
            _ => Ok(Stmt::Expr(Box::new(self.expr()?), line)),
        }
    }

    /// La testa del ciclo ha tre parti (`LABEL; target; sequenza`) invece di due?
    ///
    /// `forindex (var i; lista)` e `forindex (OUTER; var i; lista)` sono
    /// indistinguibili guardando i primi due token: conta i `;` di primo livello
    /// fino alla parentesi che chiude la testa.
    /// Ci sono almeno `want` `;` di primo livello nella testa del ciclo?
    ///
    /// Serve a distinguere `while (cond)` da `while (ETICHETTA; cond)` e
    /// `for (init; test; step)` da `for (ETICHETTA; init; test; step)` prima di
    /// consumare il primo simbolo.
    fn head_has_semis(&self, want: usize) -> bool {
        let mut depth = 0usize;
        let mut semis = 0usize;
        for tok in self.toks.iter().skip(self.pos) {
            match &tok.tok {
                Tok::LPar | Tok::LBracket | Tok::LBrace => depth += 1,
                Tok::RPar | Tok::RBracket | Tok::RBrace => {
                    if depth == 0 {
                        return semis >= want;
                    }
                    depth -= 1;
                }
                Tok::Semi if depth == 0 => semis += 1,
                Tok::Eof => return false,
                _ => {}
            }
            if semis >= want {
                return true;
            }
        }
        semis >= want
    }

    fn head_has_three_parts(&self) -> bool {
        let mut depth = 0usize;
        let mut semis = 0usize;
        for tok in self.toks.iter().skip(self.pos) {
            match &tok.tok {
                Tok::LPar | Tok::LBracket | Tok::LBrace => depth += 1,
                Tok::RPar | Tok::RBracket | Tok::RBrace => {
                    if depth == 0 {
                        return semis >= 2;
                    }
                    depth -= 1;
                }
                Tok::Semi if depth == 0 => semis += 1,
                Tok::Eof => return semis >= 2,
                _ => {}
            }
        }
        semis >= 2
    }

    fn optional_label(&mut self) -> Option<Str> {
        match self.peek().clone() {
            Tok::Sym(s) => {
                self.advance();
                Some(s)
            }
            _ => None,
        }
    }

    /// Corpo di un controllo: blocco o singola istruzione.
    fn body(&mut self) -> PResult<Vec<Stmt>> {
        // Corpo vuoto: `if (x)` seguito solo da un commento e poi `}`
        // (`repl.nas:358`). In Nasal non è un errore: il corpo non c'è.
        if self.at(&Tok::RBrace) || self.at(&Tok::Eof) {
            return Ok(Vec::new());
        }
        if self.at(&Tok::LBrace) {
            self.block()
        } else {
            let st = self.statement()?;
            // `;` è solo un separatore: non deve impedire di vedere elsif/else
            while self.eat(&Tok::Semi) {}
            Ok(vec![st])
        }
    }

    fn block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect(Tok::LBrace, "'{'")?;
        let mut out = Vec::new();
        while !self.at(&Tok::RBrace) {
            if self.at(&Tok::Eof) {
                return Err(ParseError {
                    msg: "blocco non chiuso".into(),
                    line: self.line(),
                });
            }
            if self.eat(&Tok::Semi) {
                continue;
            }
            out.push(self.statement()?);
            while self.eat(&Tok::Semi) {}
        }
        self.expect(Tok::RBrace, "'}'")?;
        Ok(out)
    }

    fn var_decl(&mut self) -> PResult<Stmt> {
        let line = self.line();
        let first = self.var_expr()?;
        if !self.at(&Tok::Comma) {
            return Ok(Stmt::Expr(Box::new(first), line));
        }
        // Più `var` sulla stessa riga: in FG non è permesso (`var a = 1,
        // b = 2` è un errore di sintassi), lo accettiamo come sequenza.
        let mut stmts = vec![Stmt::Expr(Box::new(first), line)];
        while self.eat(&Tok::Comma) {
            let name = self.symbol()?;
            let value = if self.eat(&Tok::Assign) {
                Some(Box::new(self.assignment()?))
            } else {
                None
            };
            stmts.push(Stmt::Expr(
                Box::new(Expr::VarDecl(VarBinding::One(name), value)),
                line,
            ));
        }
        Ok(Stmt::Block(stmts))
    }

    /// `var x` / `var x = e` / `var (a, b) = e` come espressione.
    fn var_expr(&mut self) -> PResult<Expr> {
        self.expect(Tok::Var, "var")?;
        let binding = if self.eat(&Tok::LPar) {
            let mut names = Vec::new();
            loop {
                names.push(self.symbol()?);
                if self.eat(&Tok::Comma) {
                    continue;
                }
                break;
            }
            self.expect(Tok::RPar, "')' nella var multipla")?;
            VarBinding::Unpack(names)
        } else {
            VarBinding::One(self.symbol()?)
        };
        // `var x = e` è la forma normale; gli operatori composti (`var x -= e`,
        // `bk117-b2/Nasal/fcs.nas`) sono "dichiara" seguito dall'assegnamento,
        // come nel C (che poi fallisce a runtime con "undefined symbol z").
        match self.assign_op() {
            Some(AssignOp::Set) => {
                self.advance();
                let value = Box::new(self.assignment()?);
                // Il locale esiste **dopo** il suo inizializzatore (oracolo:
                // `print(x); var x = 1;` è "undefined symbol").
                self.declare_binding(&binding);
                Ok(Expr::VarDecl(binding, Some(value)))
            }
            Some(op) => {
                let VarBinding::One(name) = binding.clone() else {
                    return Err(ParseError {
                        msg: "operatore composto dopo var multipla".into(),
                        line: self.line(),
                    });
                };
                self.advance();
                let value = self.assignment()?;
                Ok(Expr::Seq(vec![
                    Expr::VarDecl(binding, None),
                    Expr::Assign(op, LValue::Local(name), Box::new(value)),
                ]))
            }
            None => {
                self.declare_binding(&binding);
                Ok(Expr::VarDecl(binding, None))
            }
        }
    }

    fn if_stmt(&mut self) -> PResult<Stmt> {
        let line = self.line();
        self.advance(); // if
        let mut arms = Vec::new();
        self.expect(Tok::LPar, "'(' dopo if")?;
        let cond = Box::new(self.expr()?);
        self.expect(Tok::RPar, "')'")?;
        arms.push((cond, self.body()?));
        while self.eat(&Tok::Elsif) {
            self.expect(Tok::LPar, "'(' dopo elsif")?;
            let c = Box::new(self.expr()?);
            self.expect(Tok::RPar, "')'")?;
            arms.push((c, self.body()?));
        }
        let other = if self.eat(&Tok::Else) {
            Some(self.body()?)
        } else {
            None
        };
        Ok(Stmt::If(arms, other, line))
    }

    fn for_stmt(&mut self) -> PResult<Stmt> {
        let line = self.line();
        self.advance(); // for
        self.expect(Tok::LPar, "'(' dopo for")?;
        // `for (ETICHETTA; init; test; step)`: quattro parti invece di tre.
        let label = if matches!(self.peek(), Tok::Sym(_)) && self.head_has_semis(3) {
            let name = self.symbol()?;
            self.expect(Tok::Semi, "';' dopo l'etichetta del ciclo")?;
            Some(name)
        } else {
            None
        };
        let init = if self.at(&Tok::Semi) {
            self.advance();
            None
        } else {
            let st = self.statement()?;
            self.expect(Tok::Semi, "';' nella testa del for")?;
            Some(Box::new(st))
        };
        let cond = if self.at(&Tok::Semi) {
            None
        } else {
            Some(Box::new(self.expr()?))
        };
        self.expect(Tok::Semi, "';' nella testa del for")?;
        let step = if self.at(&Tok::RPar) {
            None
        } else {
            Some(Box::new(self.expr()?))
        };
        self.expect(Tok::RPar, "')'")?;
        let body = self.body()?;
        Ok(Stmt::For(init, cond, step, body, label, line))
    }

    /// `foreach (x; vettore)` / `forindex (i; vettore)`.
    fn foreach_stmt(&mut self) -> PResult<Stmt> {
        let line = self.line();
        let by_index = self.at(&Tok::Forindex);
        self.advance();
        self.expect(Tok::LPar, "'('")?;
        // `forindex (OUTER; var i; lista)`: l'etichetta del ciclo (Nasal la
        // permette, e `geo.nas` la usa con `continue OUTER`).
        let label = if matches!(self.peek(), Tok::Sym(_)) && self.head_has_three_parts() {
            let name = self.symbol()?;
            self.expect(Tok::Semi, "';' dopo l'etichetta del ciclo")?;
            Some(name)
        } else {
            None
        };
        let target = if self.eat(&Tok::Var) {
            // `foreach (var x; …)` è la forma usata negli aerei: è un locale
            let name = self.symbol()?;
            let slot = self.declare_local(&name);
            if slot == u16::MAX {
                LValue::Local(name)
            } else {
                LValue::Slot(slot)
            }
        } else {
            let raw = self.expr()?;
            self.lvalue_from_expr(raw)?
        };
        self.expect(Tok::Semi, "';' nella testa del ciclo")?;
        let iter = Box::new(self.expr()?);
        self.expect(Tok::RPar, "')'")?;
        let body = self.body()?;
        Ok(if by_index {
            Stmt::ForIndex(target, iter, body, label, line)
        } else {
            Stmt::Foreach(target, iter, body, label, line)
        })
    }

    // ----------------------------------------------------------------------
    // Espressioni
    // ----------------------------------------------------------------------

    fn expr(&mut self) -> PResult<Expr> {
        self.assignment()
    }

    /// L'operatore di assegnamento davanti, se c'è (`=`, `+=`, `-=`, …).
    fn assign_op(&self) -> Option<AssignOp> {
        match self.peek() {
            Tok::Assign => Some(AssignOp::Set),
            Tok::PlusEq => Some(AssignOp::Add),
            Tok::MinusEq => Some(AssignOp::Sub),
            Tok::MulEq => Some(AssignOp::Mul),
            Tok::DivEq => Some(AssignOp::Div),
            Tok::CatEq => Some(AssignOp::Cat),
            Tok::BitAndEq => Some(AssignOp::BitAnd),
            Tok::BitOrEq => Some(AssignOp::BitOr),
            Tok::BitXorEq => Some(AssignOp::BitXor),
            _ => None,
        }
    }

    fn assignment(&mut self) -> PResult<Expr> {
        let lhs = self.ternary()?;
        let op = self.assign_op();
        if let Some(op) = op {
            self.advance();
            let target = self.lvalue_from_expr(lhs)?;
            let value = self.assignment()?; // destra associativa
            return Ok(Expr::Assign(op, target, Box::new(value)));
        }
        Ok(lhs)
    }

    /// Un simbolo come espressione: **slot** se è un locale della funzione in
    /// corso di parsing, altrimenti nome (percorso dinamico: chiusure, globali).
    fn name_expr(&self, name: Str) -> Expr {
        // Fuori da una funzione (chunk di primo livello) i `var` sono globali
        // del chunk e restano dinamici: gli slot sono una cosa delle chiamate.
        if self.scopes.len() < 2 {
            return Expr::Var(name);
        }
        match self
            .scopes
            .last()
            .and_then(|s| s.iter().position(|n| *n == name))
        {
            Some(i) => Expr::Local(i as u16),
            None => Expr::Var(name),
        }
    }

    /// Dichiara i nomi di un `var` (uno o lo spacchettamento `var (a, b)`).
    fn declare_binding(&mut self, binding: &VarBinding) {
        match binding {
            VarBinding::One(name) => {
                self.declare_local(name);
            }
            VarBinding::Unpack(names) => {
                for n in names {
                    self.declare_local(n);
                }
            }
        }
    }

    /// Dichiara un locale (dopo il suo inizializzatore) e torna lo slot.
    fn declare_local(&mut self, name: &Str) -> u16 {
        // Vedi `name_expr`: nel chunk non si dichiara nulla di statico.
        if self.scopes.len() < 2 {
            return u16::MAX;
        }
        let scope = self.scopes.last_mut().expect("scope");
        match scope.iter().position(|n| n == name) {
            Some(i) => i as u16,
            None => {
                scope.push(name.clone());
                (scope.len() - 1) as u16
            }
        }
    }

    /// Converte un'espressione in destinazione (`genLValue`).
    fn lvalue_from_expr(&mut self, e: Expr) -> PResult<LValue> {
        match e {
            Expr::Var(name) => Ok(match self.name_expr(name.clone()) {
                Expr::Local(i) => LValue::Slot(i),
                _ => LValue::Symbol(name),
            }),
            Expr::Local(i) => Ok(LValue::Slot(i)),
            // `arg` è una variabile come le altre (arg = arg[0])
            Expr::Arg => Ok(LValue::Symbol(Str::from("arg"))),
            // `(a, b) = …`
            Expr::Vec(items) => {
                let mut targets = Vec::with_capacity(items.len());
                for it in items {
                    targets.push(self.lvalue_from_expr(it)?);
                }
                Ok(LValue::Tuple(targets))
            }
            // `(a, var b) = f();` — dichiarazione dentro un'assegnazione multipla
            // (geo.nas la usa: `(me.result, var removed, var added) = me.diff(…)`)
            Expr::VarDecl(crate::ast::VarBinding::One(name), None) => Ok(LValue::Local(name)),
            Expr::Member(obj, name, false) => Ok(LValue::Member(obj, name)),
            Expr::Index(obj, idx) => Ok(LValue::Index(obj, idx)),
            other => Err(ParseError {
                msg: format!("assegnazione a un'espressione non valida: {other:?}"),
                line: self.line(),
            }),
        }
    }

    fn ternary(&mut self) -> PResult<Expr> {
        let cond = self.binary(3)?;
        if self.eat(&Tok::Question) {
            let a = self.ternary()?;
            self.expect(Tok::Colon, "':' nel ?:")?;
            let b = self.ternary()?;
            return Ok(Expr::Ternary(Box::new(cond), Box::new(a), Box::new(b)));
        }
        Ok(cond)
    }

    fn binop(t: &Tok) -> Option<(BinOp, u8, bool)> {
        // (operatore, precedenza, destra-associativo)
        Some(match t {
            Tok::NullChain => (BinOp::NullChain, 3, true),
            Tok::BitOr => (BinOp::BitOr, 4, false),
            Tok::BitXor => (BinOp::BitXor, 5, false),
            Tok::BitAnd => (BinOp::BitAnd, 6, false),
            Tok::Or => (BinOp::Or, 7, false),
            Tok::And => (BinOp::And, 8, false),
            Tok::Eq => (BinOp::Eq, 9, false),
            Tok::Neq => (BinOp::Neq, 9, false),
            Tok::Lt => (BinOp::Lt, 10, false),
            Tok::Lte => (BinOp::Lte, 10, false),
            Tok::Gt => (BinOp::Gt, 10, false),
            Tok::Gte => (BinOp::Gte, 10, false),
            Tok::Plus => (BinOp::Add, 11, false),
            Tok::Minus => (BinOp::Sub, 11, false),
            Tok::Cat => (BinOp::Cat, 11, false),
            Tok::Mul => (BinOp::Mul, 12, false),
            Tok::Div => (BinOp::Div, 12, false),
            _ => return None,
        })
    }

    fn binary(&mut self, min_prec: u8) -> PResult<Expr> {
        let mut lhs = self.unary()?;
        while let Some((op, prec, right)) = Self::binop(self.peek()) {
            if prec < min_prec {
                break;
            }
            self.advance();
            let next_min = if right { prec } else { prec + 1 };
            let rhs = self.binary(next_min)?;
            lhs = Expr::Binary(op, Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> PResult<Expr> {
        // `var x = …` in posizione di espressione
        if self.at(&Tok::Var) {
            return self.var_expr();
        }
        // `return` come espressione (`a or return;`)
        if self.at(&Tok::Return) {
            self.advance();
            let value = if self.at(&Tok::Semi)
                || self.at(&Tok::RPar)
                || self.at(&Tok::RBrace)
                || self.at(&Tok::Comma)
                || self.at(&Tok::Eof)
            {
                None
            } else {
                Some(Box::new(self.assignment()?))
            };
            return Ok(Expr::Return(value));
        }
        let op = match self.peek() {
            Tok::Minus => Some(UnOp::Neg),
            Tok::Not => Some(UnOp::Not),
            Tok::Cat => Some(UnOp::BitNeg), // `~x`: negazione bit a bit
            _ => None,
        };
        if let Some(op) = op {
            self.advance();
            let inner = self.unary()?;
            return Ok(Expr::Unary(op, Box::new(inner)));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> PResult<Expr> {
        let mut e = self.primary()?;
        loop {
            match self.peek().clone() {
                Tok::Dot | Tok::NullAccess => {
                    let null_safe = self.at(&Tok::NullAccess);
                    self.advance();
                    let name = self.symbol()?;
                    // chiamata di metodo: `a.b(…)` → `me` = a
                    if self.at(&Tok::LPar) {
                        let (pos, named) = self.any_args()?;
                        e = if named.is_empty() {
                            Expr::MethodCall(Box::new(e), name, pos)
                        } else {
                            Expr::NamedMethodCall(Box::new(e), name, named)
                        };
                    } else {
                        e = Expr::Member(Box::new(e), name, null_safe);
                    }
                }
                Tok::LBracket => {
                    self.advance();
                    let first = if self.at(&Tok::Colon) {
                        None
                    } else {
                        Some(Box::new(self.expr()?))
                    };
                    if self.eat(&Tok::Colon) {
                        let last = if self.at(&Tok::RBracket) {
                            None
                        } else {
                            Some(Box::new(self.expr()?))
                        };
                        self.expect(Tok::RBracket, "']'")?;
                        e = Expr::Slice(Box::new(e), first, last);
                    } else {
                        let idx = first.ok_or(ParseError {
                            msg: "indice mancante".into(),
                            line: self.line(),
                        })?;
                        self.expect(Tok::RBracket, "']'")?;
                        e = Expr::Index(Box::new(e), idx);
                    }
                }
                Tok::LPar => {
                    let (pos, named) = self.any_args()?;
                    e = if named.is_empty() {
                        Expr::Call(Box::new(e), pos)
                    } else {
                        Expr::NamedCall(Box::new(e), named)
                    };
                }
                _ => break,
            }
        }
        Ok(e)
    }

    /// Legge `( … )` distinguendo argomenti posizionali e con nome.
    fn any_args(&mut self) -> PResult<CallArgs> {
        self.expect(Tok::LPar, "'('")?;
        let mut pos = Vec::new();
        let mut named = Vec::new();
        if self.eat(&Tok::RPar) {
            return Ok((pos, named));
        }
        // `nome:` come primo argomento ⇒ tutta la chiamata è con nomi
        let is_named = matches!(
            (
                self.peek().clone(),
                self.toks[(self.pos + 1).min(self.toks.len() - 1)]
                    .tok
                    .clone()
            ),
            (Tok::Sym(_), Tok::Colon)
        );
        loop {
            if is_named {
                let key = match self.peek().clone() {
                    Tok::Sym(s) => {
                        self.advance();
                        s
                    }
                    Tok::Str(s) => {
                        self.advance();
                        s
                    }
                    other => {
                        return Err(ParseError {
                            msg: format!("nome di argomento non valido: {other:?}"),
                            line: self.line(),
                        });
                    }
                };
                self.expect(Tok::Colon, "':' nell'argomento con nome")?;
                let value = if self.at(&Tok::Comma) || self.at(&Tok::RPar) {
                    Expr::Nil
                } else {
                    self.expr()?
                };
                named.push((key, value));
            } else {
                // casella vuota in una chiamata (`f(1,,3)`): vale nil — è la
                // forma che gli aerei usano per saltare un parametro
                // (`setlistener(path, cb,, 0)`), e il C la accetta.
                pos.push(if self.at(&Tok::Comma) || self.at(&Tok::RPar) {
                    Expr::Nil
                } else {
                    self.expr()?
                });
            }
            if self.eat(&Tok::Comma) {
                if self.at(&Tok::RPar) {
                    break; // virgola finale tollerata
                }
                continue;
            }
            break;
        }
        self.expect(Tok::RPar, "')'")?;
        Ok((pos, named))
    }

    fn primary(&mut self) -> PResult<Expr> {
        let line = self.line();
        match self.peek().clone() {
            Tok::Num(n) => {
                self.advance();
                Ok(Expr::Num(n))
            }
            Tok::Str(s) => {
                self.advance();
                Ok(Expr::Str(s))
            }
            Tok::Nil => {
                self.advance();
                Ok(Expr::Nil)
            }
            Tok::True => {
                self.advance();
                Ok(Expr::True)
            }
            Tok::False => {
                self.advance();
                Ok(Expr::False)
            }
            Tok::Sym(name) => {
                self.advance();
                Ok(match &*name {
                    "me" => Expr::Me,
                    "arg" => Expr::Arg,
                    _ => self.name_expr(name),
                })
            }
            Tok::LPar => {
                self.advance();
                // `()` è un'espressione che vale nil (verificato con l'oracolo:
                // `var y = ();` dà nil). Serve a `return();` di local_weather.nas.
                if self.eat(&Tok::RPar) {
                    return Ok(Expr::Nil);
                }
                let first = self.expr()?;
                if self.at(&Tok::Comma) {
                    // lista comma: `(1, 2)` vale un vettore (genCommaList)
                    let mut items = vec![first];
                    while self.eat(&Tok::Comma) {
                        if self.at(&Tok::RPar) {
                            break;
                        }
                        items.push(self.expr()?);
                    }
                    self.expect(Tok::RPar, "')'")?;
                    return Ok(Expr::Vec(items));
                }
                self.expect(Tok::RPar, "')'")?;
                Ok(first)
            }
            Tok::LBracket => {
                self.advance();
                let mut items = Vec::new();
                if self.eat(&Tok::RBracket) {
                    return Ok(Expr::Vec(items));
                }
                loop {
                    // casella vuota (`[,,]`, `[1,,2]`): vale nil in Nasal
                    if self.at(&Tok::Comma) {
                        items.push(Expr::Nil);
                    } else {
                        items.push(self.expr()?);
                    }
                    if self.eat(&Tok::Comma) {
                        if self.at(&Tok::RBracket) {
                            break; // virgola finale: nessun elemento in più
                        }
                        continue;
                    }
                    break;
                }
                self.expect(Tok::RBracket, "']'")?;
                Ok(Expr::Vec(items))
            }
            // I cicli sono espressioni che valgono nil: `var x = foreach (…) …`
            // (weather_scenario.nas). Il valore lo decide l'interprete.
            Tok::Foreach | Tok::Forindex => Ok(Expr::Stmt(Box::new(self.foreach_stmt()?))),
            Tok::While => Ok(Expr::Stmt(Box::new(self.statement()?))),
            Tok::For => Ok(Expr::Stmt(Box::new(self.statement()?))),
            Tok::LBrace => {
                self.advance();
                let mut items = Vec::new();
                if self.eat(&Tok::RBrace) {
                    return Ok(Expr::Hash(items));
                }
                loop {
                    let key = match self.peek().clone() {
                        Tok::Sym(s) => {
                            self.advance();
                            s
                        }
                        Tok::Str(s) => {
                            self.advance();
                            s
                        }
                        Tok::Num(n) => {
                            self.advance();
                            Str::from(crate::num::fromnum(n))
                        }
                        other => {
                            return Err(ParseError {
                                msg: format!("chiave di hash non valida: {other:?}"),
                                line,
                            });
                        }
                    };
                    self.expect(Tok::Colon, "':' nella tabella")?;
                    // valore vuoto (`model:,`) vale nil
                    let value = if self.at(&Tok::Comma) || self.at(&Tok::RBrace) {
                        Expr::Nil
                    } else {
                        self.expr()?
                    };
                    items.push((key, value));
                    if self.eat(&Tok::Comma) {
                        if self.at(&Tok::RBrace) {
                            break;
                        }
                        continue;
                    }
                    break;
                }
                self.expect(Tok::RBrace, "'}'")?;
                Ok(Expr::Hash(items))
            }
            Tok::Func => self.func_def(),
            other => Err(ParseError {
                msg: format!("espressione inattesa: {other:?}"),
                line,
            }),
        }
    }

    fn func_def(&mut self) -> PResult<Expr> {
        let line = self.line();
        self.advance(); // func
        let mut params = Vec::new();
        let mut defaults = Vec::new();
        let mut rest = None;
        // Un nuovo scope di funzione: i parametri sono i primi slot, poi i `var`
        // del corpo. `local`/`arg` restano nomi dinamici (li mette l'interprete
        // nel namespace dei `vars`).
        self.scopes.push(Vec::new());
        // `func { … }` senza lista di argomenti è valido (arglist opzionale
        // in codegen.c: `if (arglist)`), così come `func expr` / `func m.f()`.
        if !self.at(&Tok::LPar) {
            let body = if self.at(&Tok::LBrace) {
                self.block()?
            } else if self.starts_statement() {
                let st = self.statement()?;
                while self.eat(&Tok::Semi) {}
                vec![st]
            } else {
                Vec::new() // `func` senza corpo: dichiarazione vuota
            };
            let locals = std::rc::Rc::new(self.scopes.pop().expect("scope"));
            return Ok(Expr::Func(Rc::new(FuncDef {
                src: self.name.clone(),
                params,
                defaults,
                rest,
                locals,
                body,
                line,
            })));
        }
        self.expect(Tok::LPar, "'(' dopo func")?;
        if !self.eat(&Tok::RPar) {
            loop {
                if self.eat(&Tok::Ellipsis) {
                    // forma `...rest` (accettata come superset)
                    rest = Some(self.symbol()?);
                    break;
                }
                let name = self.symbol()?;
                if self.eat(&Tok::Ellipsis) {
                    // forma di FG: `func(dialog, objects...)`
                    rest = Some(name);
                    break;
                }
                let default = if self.eat(&Tok::Assign) {
                    Some(self.expr()?)
                } else {
                    None
                };
                params.push(name.clone());
                defaults.push(default);
                self.declare_local(&name);
                if self.eat(&Tok::Comma) {
                    continue;
                }
                break;
            }
            self.expect(Tok::RPar, "')'")?;
        }
        let body = if self.at(&Tok::LBrace) {
            self.block()?
        } else if self.starts_statement() {
            // corpo di una sola istruzione: `func(a, b) a > b ? a : b`
            let st = self.statement()?;
            while self.eat(&Tok::Semi) {}
            vec![st]
        } else {
            Vec::new() // `update: func()` = dichiarazione senza corpo
        };
        let locals = std::rc::Rc::new(self.scopes.pop().expect("scope"));
        Ok(Expr::Func(Rc::new(FuncDef {
            src: self.name.clone(),
            params,
            defaults,
            rest,
            locals,
            body,
            line,
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(src: &str) -> Vec<Stmt> {
        match parse(src) {
            Ok(v) => v,
            Err(e) => panic!("parse '{}': {} (riga {})", src, e.msg, e.line),
        }
    }

    #[test]
    fn precedence_is_nasal_not_c() {
        // `or` lega più stretto di `|`, `~` è concatenazione binaria
        let st = ok("a = 1 | 2 or 3;");
        let Stmt::Expr(boxed, _) = &st[0] else {
            panic!("non è un'espressione")
        };
        let Expr::Assign(_, _, rhs) = &**boxed else {
            panic!("atteso assegnazione");
        };
        let Expr::Binary(BinOp::BitOr, _, right) = rhs.as_ref() else {
            panic!("atteso | alla radice, trovato {rhs:?}");
        };
        assert!(matches!(right.as_ref(), Expr::Binary(BinOp::Or, _, _)));
    }

    #[test]
    fn control_flow_and_literals() {
        ok("if (a) { b = 1; } elsif (c) b = 2; else { b = 3; }");
        ok("while (i < 10) i += 1;");
        ok("for (var i = 0; i < 3; i += 1) print(i);");
        ok("foreach (v; [1,2,3]) { print(v); }");
        ok("forindex (i; lista) print(i);");
        ok("var h = { a: 1, \"b\": 2 };");
        ok("var f = func(x, y = 2, ...r) { return x + y; };");
        ok("var v = lista[1:3]; var w = v[:2];");
        ok("x = a?.b ?? 5;");
    }

    #[test]
    fn reports_line_of_the_error() {
        let e = parse("var a = 1;\nvar b = ;\n").unwrap_err();
        assert_eq!(e.line, 2);
    }
}

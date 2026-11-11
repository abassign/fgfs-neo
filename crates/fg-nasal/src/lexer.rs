//! Lexer Nasal: porting di `simgear/nasal/lex.c`.
//!
//! Fedeltà al C dove conta per il comportamento dei modelli:
//! - `#` commenta fino a fine riga;
//! - le stringhe si delimitano con `'`, `"` o backtick (backtick = carattere
//!   singolo, come `charLiteral` in lex.c);
//! - in `'…'` l'unico escape è `''`; in `"…"` valgono `\n \t \r \\ \" \` \xNN`
//!   e un escape sconosciuto lascia il backslash;
//! - i numeri sono `0x…`, `0o…`, decimali con `.` e esponente; il segno **non**
//!   fa parte del letterale (`-1` è unario);
//! - le parole chiave vincono sui simboli più lunghi (`or` vs `orchid`).

use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    // letterali e nomi
    Num(f64),
    Str(Rc<str>),
    Sym(Rc<str>),

    // parole chiave
    And,
    Or,
    Not,
    Nil,
    True,
    False,
    If,
    Elsif,
    Else,
    For,
    Foreach,
    Forindex,
    While,
    Return,
    Break,
    Continue,
    Func,
    Var,

    // operatori
    BitAnd,
    BitOr,
    BitXor,
    LPar,
    RPar,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    Mul,
    Plus,
    Minus,
    Div,
    Cat,
    Colon,
    Dot,
    Comma,
    Semi,
    Assign,
    Lt,
    Lte,
    Eq,
    Neq,
    Gt,
    Gte,
    Ellipsis,
    Question,
    PlusEq,
    MinusEq,
    MulEq,
    DivEq,
    CatEq,
    BitAndEq,
    BitOrEq,
    BitXorEq,
    NullChain,
    NullAccess,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub line: u32,
}

#[derive(Debug)]
pub struct LexError {
    pub msg: String,
    pub line: u32,
}

/// Le parole chiave e gli operatori, dal più lungo al più corto: vince il
/// match più lungo (come `tryLexemes`).
const LEXEMES: &[(&str, Tok)] = &[
    ("forindex", Tok::Forindex),
    ("foreach", Tok::Foreach),
    ("continue", Tok::Continue),
    ("elsif", Tok::Elsif),
    ("return", Tok::Return),
    ("break", Tok::Break),
    ("while", Tok::While),
    ("false", Tok::False),
    ("func", Tok::Func),
    ("else", Tok::Else),
    ("true", Tok::True),
    ("and", Tok::And),
    ("nil", Tok::Nil),
    ("or", Tok::Or),
    ("for", Tok::For),
    ("if", Tok::If),
    ("var", Tok::Var),
    ("...", Tok::Ellipsis),
    ("??", Tok::NullChain),
    ("?.", Tok::NullAccess),
    ("+=", Tok::PlusEq),
    ("-=", Tok::MinusEq),
    ("*=", Tok::MulEq),
    ("/=", Tok::DivEq),
    ("~=", Tok::CatEq),
    ("&=", Tok::BitAndEq),
    ("|=", Tok::BitOrEq),
    ("^=", Tok::BitXorEq),
    ("<=", Tok::Lte),
    ("==", Tok::Eq),
    ("!=", Tok::Neq),
    (">=", Tok::Gte),
    ("!", Tok::Not),
    ("&", Tok::BitAnd),
    ("|", Tok::BitOr),
    ("^", Tok::BitXor),
    ("(", Tok::LPar),
    (")", Tok::RPar),
    ("[", Tok::LBracket),
    ("]", Tok::RBracket),
    ("{", Tok::LBrace),
    ("}", Tok::RBrace),
    ("*", Tok::Mul),
    ("+", Tok::Plus),
    ("-", Tok::Minus),
    ("/", Tok::Div),
    ("~", Tok::Cat),
    (":", Tok::Colon),
    (".", Tok::Dot),
    (",", Tok::Comma),
    (";", Tok::Semi),
    ("=", Tok::Assign),
    ("<", Tok::Lt),
    (">", Tok::Gt),
    ("?", Tok::Question),
];

fn is_ident_start(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphabetic()
}

fn is_ident(c: u8) -> bool {
    c == b'_' || c.is_ascii_alphanumeric()
}

fn hexval(c: u8) -> Option<u32> {
    (c as char).to_digit(16)
}

/// Tokenizza il sorgente. Gli a capo contano solo per i numeri di riga.
pub fn lex(src: &str) -> Result<Vec<Token>, LexError> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut line = 1u32;

    while i < b.len() {
        let c = b[i];
        match c {
            b' ' | b'\t' | b'\r' | b'\x0c' | b'\x0b' => i += 1,
            b'\n' => {
                line += 1;
                i += 1;
            }
            b'#' => {
                // commento fino a fine riga (il newline resta da consumare)
                while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                    i += 1;
                }
            }
            b'\'' | b'"' | b'`' => {
                let start_line = line;
                let (tok, next) = lex_string(b, i, c, start_line)?;
                out.push(Token {
                    tok,
                    line: start_line,
                });
                // una stringa non può contenere newline non escapati
                i = next;
            }
            _ if c.is_ascii_digit()
                || (c == b'.' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) =>
            {
                let (tok, next) = lex_number(b, i)?;
                out.push(Token { tok, line });
                i = next;
            }
            _ if is_ident_start(c) => {
                let start = i;
                while i < b.len() && is_ident(b[i]) {
                    i += 1;
                }
                let word = &src[start..i];
                // le parole chiave vincono solo su match esatto (un simbolo
                // più lungo, es. "orchid", resta un simbolo)
                match LEXEMES.iter().find(|(s, _)| *s == word) {
                    Some((_, tok)) => out.push(Token {
                        tok: tok.clone(),
                        line,
                    }),
                    None => out.push(Token {
                        tok: Tok::Sym(Rc::from(word)),
                        line,
                    }),
                }
            }
            _ => {
                let rest = &src[i..];
                let mut best: Option<(usize, &Tok)> = None;
                for (s, tok) in LEXEMES {
                    if rest.starts_with(s) && best.is_none_or(|(len, _)| s.len() > len) {
                        best = Some((s.len(), tok));
                    }
                }
                match best {
                    Some((len, tok)) => {
                        out.push(Token {
                            tok: tok.clone(),
                            line,
                        });
                        i += len;
                    }
                    None => {
                        return Err(LexError {
                            msg: format!("carattere illegale 0x{c:02x}"),
                            line,
                        });
                    }
                }
            }
        }
    }
    out.push(Token {
        tok: Tok::Eof,
        line,
    });
    Ok(out)
}

fn lex_number(b: &[u8], start: usize) -> Result<(Tok, usize), LexError> {
    let mut i = start;
    // 0x / 0o
    if b[i] == b'0' && i + 2 < b.len() {
        if b[i + 1] == b'x' && hexval(b[i + 2]).is_some() {
            i += 2;
            let mut d = 0.0;
            while i < b.len() {
                match hexval(b[i]) {
                    Some(n) => {
                        d = d * 16.0 + n as f64;
                        i += 1;
                    }
                    None => break,
                }
            }
            return Ok((Tok::Num(d), i));
        }
        if b[i + 1] == b'o' && (b'0'..=b'7').contains(&b[i + 2]) {
            i += 2;
            let mut d = 0.0;
            while i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                d = d * 8.0 + (b[i] - b'0') as f64;
                i += 1;
            }
            return Ok((Tok::Num(d), i));
        }
    }

    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i + 1 < b.len() && (b[i] == b'e' || b[i] == b'E') {
        let mut j = i + 1;
        if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
            j += 1;
        }
        if j < b.len() && b[j].is_ascii_digit() {
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            i = j;
        }
    }
    let text = std::str::from_utf8(&b[start..i]).unwrap_or("0");
    Ok((Tok::Num(text.parse::<f64>().unwrap_or(0.0)), i))
}

fn lex_string(b: &[u8], start: usize, quote: u8, line: u32) -> Result<(Tok, usize), LexError> {
    let mut out = String::new();
    let mut i = start + 1;
    loop {
        if i >= b.len() {
            return Err(LexError {
                msg: "stringa non terminata".into(),
                line,
            });
        }
        let c = b[i];
        if c == quote {
            i += 1;
            break;
        }
        match c {
            b'\\' if quote == b'\'' => {
                // in apici singoli l'unico escape è '' (doppio apice)
                if i + 1 < b.len() && b[i + 1] == b'\'' {
                    out.push('\'');
                    i += 2;
                } else {
                    out.push('\\');
                    i += 1;
                }
            }
            b'\\' => {
                if i + 1 >= b.len() {
                    return Err(LexError {
                        msg: "stringa non terminata".into(),
                        line,
                    });
                }
                let e = b[i + 1];
                i += 2;
                match e {
                    b'"' => out.push('"'),
                    b'r' => out.push('\r'),
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'\\' => out.push('\\'),
                    b'`' => out.push('`'),
                    b'x' => {
                        if i + 1 >= b.len() {
                            return Err(LexError {
                                msg: "escape \\x incompleto".into(),
                                line,
                            });
                        }
                        let hi = hexval(b[i]).ok_or(LexError {
                            msg: "escape \\x non esadecimale".into(),
                            line,
                        })?;
                        let lo = hexval(b[i + 1]).ok_or(LexError {
                            msg: "escape \\x non esadecimale".into(),
                            line,
                        })?;
                        i += 2;
                        out.push((hi * 16 + lo) as u8 as char);
                    }
                    _ => {
                        // escape sconosciuto: il backslash resta
                        out.push('\\');
                        i -= 1;
                    }
                }
            }
            _ => {
                // Copia il carattere UTF-8 così com'è.
                let ch_len = utf8_len(c);
                let end = (i + ch_len).min(b.len());
                out.push_str(&String::from_utf8_lossy(&b[i..end]));
                i = end;
            }
        }
    }
    if quote == b'`' {
        // backtick = letterale carattere singolo (code point)
        let mut it = out.chars();
        let ch = it.next().unwrap_or('\0');
        if it.next().is_some() {
            return Err(LexError {
                msg: "costante carattere non valida".into(),
                line,
            });
        }
        return Ok((Tok::Num(ch as u32 as f64), i));
    }
    Ok((Tok::Str(Rc::from(out.as_str())), i))
}

fn utf8_len(c: u8) -> usize {
    if c < 0x80 {
        1
    } else if c >> 5 == 0b110 {
        2
    } else if c >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(src: &str) -> Vec<Tok> {
        lex(src).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn keywords_beat_symbols() {
        assert_eq!(toks("or"), vec![Tok::Or, Tok::Eof]);
        assert_eq!(toks("orchid"), vec![Tok::Sym(Rc::from("orchid")), Tok::Eof]);
        assert_eq!(toks("forindex"), vec![Tok::Forindex, Tok::Eof]);
    }

    #[test]
    fn numbers_hex_octal_exponent() {
        assert_eq!(toks("0x1f"), vec![Tok::Num(31.0), Tok::Eof]);
        assert_eq!(toks("0o17"), vec![Tok::Num(15.0), Tok::Eof]);
        assert_eq!(toks("1.5e-3"), vec![Tok::Num(0.0015), Tok::Eof]);
        // "-1" è unario: il segno non è nel letterale
        assert_eq!(toks("-1"), vec![Tok::Minus, Tok::Num(1.0), Tok::Eof]);
    }

    #[test]
    fn strings_and_comments() {
        assert_eq!(
            toks(
                r#""a\nb" # coda
                   'it''s' `x`"#
            ),
            vec![
                Tok::Str(Rc::from("a\nb")),
                // in apici singoli `''` chiude la stringa e ne apre un'altra
                Tok::Str(Rc::from("it")),
                Tok::Str(Rc::from("s")),
                Tok::Num('x' as u32 as f64),
                Tok::Eof
            ]
        );
    }

    #[test]
    fn tracks_lines() {
        let t = lex("a\nb\n\nc").unwrap();
        assert_eq!(t[0].line, 1);
        assert_eq!(t[1].line, 2);
        assert_eq!(t[2].line, 4);
    }
}

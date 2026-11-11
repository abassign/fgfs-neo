//! Conversione numero <-> stringa di Nasal.
//!
//! Porting fedele di `simgear/nasal/string.c` (`fromnum`/`tonum`): NASAL
//! formatta i numeri con **16 cifre decimali significative** e una regola
//! propria per la notazione scientifica, quindi `str(0.1 + 0.2)` è `"0.3"`
//! (non `"0.30000000000000004"` come in `Display` di Rust) e `1e-7` diventa
//! `"1e-07"`. Serve la stessa formattazione perché i confronti A/B e i testi
//! prodotti dai modelli (log, `sprintf`, proprietà scritta come stringa)
//! dipendono da questo.

/// Cifre decimali significative (come `DIGITS` in string.c).
const DIGITS: usize = 16;

/// `pow(10, exp)` con esattezza intera dove possibile (come `decpow`).
fn decpow(exp: i32) -> f64 {
    if !(0..DIGITS as i32).contains(&exp) {
        return 10f64.powi(exp);
    }
    let mut v = 1.0;
    let mut e = exp.abs();
    while e > 0 {
        v *= 10.0;
        e -= 1;
    }
    v
}

/// Legge una sequenza di cifre in base `base` a partire da `i` (come `readint`).
fn readint(s: &[u8], mut i: usize, base: u32) -> (usize, f64) {
    let mut v = 0.0;
    while i < s.len() {
        let nib = match (s[i] as char).to_digit(16) {
            Some(n) if n < base => n,
            _ => break,
        };
        v = v * base as f64 + nib as f64;
        i += 1;
    }
    (i, v)
}

/// Intero con segno, anche `0x`/`0o` (come `readsigned`).
/// Ritorna `(indice successivo, valore, segno)`.
fn readsigned(s: &[u8], mut i: usize) -> (usize, f64, f64) {
    let i0 = i;
    let mut sgn = 1.0;
    let mut base = 10u32;
    if i >= s.len() {
        return (s.len(), 0.0, 1.0);
    }
    if s[i] == b'+' {
        i += 1;
    } else if s[i] == b'-' {
        i += 1;
        sgn = -1.0;
    }
    if i < s.len() && s[i] == b'0' {
        i += 1;
        if i < s.len() && s[i] == b'x' {
            i += 1;
            base = 16;
        } else if i < s.len() && s[i] == b'o' {
            i += 1;
            base = 8;
        }
    }
    let (i2, val) = readint(s, i, base);
    if i0 == i && i2 == i {
        return (i0, 0.0, 1.0); // "+"/"-" da soli non sono numeri
    }
    (i2, sgn * val, sgn)
}

/// `naStr_tonum`: `None` se la stringa non è **interamente** un numero.
pub fn tonum(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let len = b.len();
    if len == 1 && matches!(b[0], b'.' | b'-' | b'+') {
        return None;
    }
    if s == "true" {
        return Some(1.0);
    }
    if s == "false" {
        return Some(0.0);
    }

    // Il segno iniziale si toglie prima, così "-.5" funziona.
    let mut sgn = 1.0;
    let mut body = b;
    if len > 1 && b[0] == b'-' && b[1] != b'-' {
        sgn = -1.0;
        body = &b[1..];
    }

    let (mut i, val, _) = readsigned(body, 0);
    let mut val = val;
    if val < 0.0 {
        sgn = -1.0;
        val = -val;
    }

    // Parte frazionaria
    let mut fraclen = 0i32;
    let mut frac = 0.0;
    if i < body.len() && body[i] == b'.' {
        i += 1;
        let (i2, f) = readint(body, i, 10);
        fraclen = (i2 - i) as i32;
        frac = f;
        i = i2;
    }
    if i == 0 {
        return None; // nessuna cifra
    }

    // Esponente
    let mut exp = 0.0;
    if i < body.len() && (body[i] == b'e' || body[i] == b'E') {
        let i0 = i + 1;
        let (i2, e, _) = readsigned(body, i0);
        if i2 == i0 {
            return None; // "e" senza numero
        }
        exp = e;
        i = i2;
    }
    if i != body.len() {
        return None; // non tutto consumato
    }
    Some(sgn * (val + frac * decpow(-fraclen)) * decpow(exp as i32))
}

/// Intero positivo in decimale (come `decprint`).
fn decprint(val: u64) -> String {
    val.to_string()
}

/// 16 cifre decimali + esponente (come `rawprint`).
fn rawprint(val: f64) -> ([u8; DIGITS], i32) {
    let exponent = val.log10().floor();
    let mut mantissa = val / 10f64.powf(exponent);
    let mut raw = [b'0'; DIGITS];
    for slot in raw.iter_mut().take(DIGITS - 1) {
        let digit = mantissa.floor();
        *slot = b'0' + digit as u8;
        mantissa -= digit;
        mantissa *= 10.0;
    }
    let mut c = mantissa.floor() as i32;
    if mantissa - c as f64 >= 0.5 {
        c += 1;
    }
    // Come il C: satura la cifra, niente carry sull'esponente.
    raw[DIGITS - 1] = b'0' + c.clamp(0, 9) as u8;
    (raw, exponent as i32 - (DIGITS as i32) + 1)
}

/// `naStr_fromnum`: stessa formattazione usata da `str()`, `print`, `~`.
pub fn fromnum(val: f64) -> String {
    if val.is_nan() {
        return "nan".into();
    }
    if val.is_infinite() {
        return if val > 0.0 { "inf" } else { "-inf" }.to_string();
    }
    if val == 0.0 {
        return "0".into(); // anche -0
    }

    let mut out = String::new();
    let mut v = val;
    if v < 0.0 {
        out.push('-');
        v = -v;
    }

    // Intero esatto: decimale semplice (in C `val == (int)val`).
    if v < 1e18 && v == v.trunc() {
        out.push_str(&decprint(v as u64));
        return out;
    }

    let (raw, exp) = rawprint(v);
    // Cifre significative: si tolgono gli zeri finali.
    let mut digs = 1;
    for i in (1..DIGITS).rev() {
        if raw[i] != b'0' {
            digs = i + 1;
            break;
        }
    }

    if exp > 0 || exp < -((DIGITS as i32) + 3) {
        // Notazione scientifica: 1.234e+07
        let e = exp + DIGITS as i32 - 1;
        out.push(raw[0] as char);
        if digs > 1 {
            out.push('.');
            for &b in raw.iter().take(digs).skip(1) {
                out.push(b as char);
            }
        }
        out.push('e');
        let (sign, ae) = if e < 0 { ('-', -e) } else { ('+', e) };
        out.push(sign);
        if ae < 10 {
            out.push('0');
        }
        out.push_str(&decprint(ae as u64));
        return out;
    }

    let int_digits = (DIGITS as i32 + exp).max(0) as usize;
    if exp < 1 - DIGITS as i32 {
        // 0.000...cifre
        out.push_str("0.");
        for _ in 0..((-(exp + DIGITS as i32)).max(0) as usize) {
            out.push('0');
        }
        for &b in raw.iter().take(digs) {
            out.push(b as char);
        }
    } else {
        for &b in raw.iter().take(int_digits) {
            out.push(b as char);
        }
        if int_digits < digs {
            out.push('.');
            for &b in raw.iter().take(digs).skip(int_digits) {
                out.push(b as char);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_print_plain() {
        // Valori verificati con /tmp/nasal-oracle/nasal-bin (string.c).
        assert_eq!(fromnum(0.0), "0");
        assert_eq!(fromnum(-0.0), "0");
        assert_eq!(fromnum(1.0), "1");
        assert_eq!(fromnum(-42.0), "-42");
        assert_eq!(fromnum(123456789.0), "123456789");
        assert_eq!(fromnum(2147483648.0), "2147483648");
        assert_eq!(fromnum(1e10), "10000000000");
    }

    #[test]
    fn fractions_match_nasal() {
        assert_eq!(fromnum(0.5), "0.5");
        assert_eq!(fromnum(0.1), "0.1");
        assert_eq!(fromnum(1.0 / 3.0), "0.3333333333333333");
        assert_eq!(fromnum(0.1 + 0.2), "0.3");
        assert_eq!(fromnum(1e-7), "1e-07");
        assert_eq!(fromnum(1e-8), "1e-08");
        assert_eq!(fromnum(1.5e20), "1.5e+20");
    }

    #[test]
    fn parse_numbers_like_nasal() {
        assert_eq!(tonum("42"), Some(42.0));
        assert_eq!(tonum("-7"), Some(-7.0));
        assert_eq!(tonum("-.5"), Some(-0.5));
        assert_eq!(tonum("0x1f"), Some(31.0));
        assert_eq!(tonum("0o17"), Some(15.0));
        assert_eq!(tonum("1e3"), Some(1000.0));
        assert_eq!(tonum("true"), Some(1.0));
        assert_eq!(tonum("false"), Some(0.0));
        assert_eq!(tonum("12abc"), None);
        assert_eq!(tonum("."), None);
        assert_eq!(tonum(""), None);
    }
}

//! # Mechanism: FG's HUD format strings (`sprintf`, as the data spells it)
//!
//! A `<label>` carries FG's own `printf` format (`"%5.0f Kts"`, `"ALT %03d"`,
//! `"%5s"`), and a tape's numbers are printed with the same rules — so this is
//! one mechanism, used by both.
//!
//! Contract: the subset the HUD data actually uses — `%%`, the flags `-`, `0`
//! and `+`, a width, a precision and the conversions `d i u f F e E g G s`; a
//! format with no conversion is literal text (FG's `(TO)` labels); `%s` of a
//! number prints it with the given precision (0 by default).
//!
//! FG reference: `$FG_ROOT/Huds/*.xml` (`<format>` items),
//! `$FG_ROOT/Docs/README.hud` §2.2.1.
//! Verified by: `the_format_is_printed_like_printf`.

use fg_props::PropValue;

pub fn print_number(value: f64, precision: usize) -> String {
    format!("{value:.precision$}")
}

/// `sprintf`, limited to what `Huds/*.xml` uses: `%%`, `%[0-][+ ][width][.prec]`
/// and the conversions `d i u f F e E g G s`.
pub fn format_value(fmt: &str, value: Option<&PropValue>) -> String {
    let mut out = String::new();
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i < chars.len() && chars[i] == '%' {
            out.push('%');
            i += 1;
            continue;
        }
        let mut left = false;
        let mut zero = false;
        let mut plus = false;
        while i < chars.len() && matches!(chars[i], '-' | '0' | '+' | ' ') {
            match chars[i] {
                '-' => left = true,
                '0' => zero = true,
                '+' => plus = true,
                _ => {}
            }
            i += 1;
        }
        let mut width = 0usize;
        while i < chars.len() && chars[i].is_ascii_digit() {
            width = width * 10 + (chars[i] as usize - '0' as usize);
            i += 1;
        }
        let mut precision = None;
        if i < chars.len() && chars[i] == '.' {
            i += 1;
            let mut p = 0usize;
            while i < chars.len() && chars[i].is_ascii_digit() {
                p = p * 10 + (chars[i] as usize - '0' as usize);
                i += 1;
            }
            precision = Some(p);
        }
        // Length modifiers are accepted and ignored (`%ld` is still a number).
        while i < chars.len() && matches!(chars[i], 'l' | 'h' | 'z') {
            i += 1;
        }
        let Some(conv) = chars.get(i).copied() else {
            out.push('%');
            break;
        };
        i += 1;
        let mut body = match conv {
            's' => match value {
                Some(PropValue::String(s)) => s.trim().to_string(),
                Some(v) => print_number(v.as_f64(), precision.unwrap_or(0)),
                None => String::new(),
            },
            'd' | 'i' | 'u' => {
                let n = value.map(|v| v.as_f64()).unwrap_or(0.0).round();
                let n = n as i64;
                if plus && n >= 0 {
                    format!("+{n}")
                } else {
                    n.to_string()
                }
            }
            'f' | 'F' => print_number(
                value.map(|v| v.as_f64()).unwrap_or(0.0),
                precision.unwrap_or(6),
            ),
            'e' | 'E' => {
                let s = format!(
                    "{:.*e}",
                    precision.unwrap_or(6),
                    value.map(|v| v.as_f64()).unwrap_or(0.0)
                );
                if conv == 'E' { s.to_uppercase() } else { s }
            }
            'g' | 'G' => {
                let v = value.map(|v| v.as_f64()).unwrap_or(0.0);
                let p = precision.unwrap_or(6);
                let s = if v != 0.0 && (v.abs() >= 1e-4 && v.abs() < 10f64.powi(p as i32)) {
                    let mut s = format!("{v:.p$}");
                    if s.contains('.') {
                        s = s.trim_end_matches('0').trim_end_matches('.').to_string();
                    }
                    s
                } else {
                    format!("{v:.*e}", p.saturating_sub(1))
                };
                if conv == 'G' { s.to_uppercase() } else { s }
            }
            other => {
                out.push('%');
                out.push(other);
                continue;
            }
        };
        if body.len() < width {
            if left {
                body.push_str(&" ".repeat(width - body.len()));
            } else {
                let pad = width - body.len();
                if zero {
                    // Zero padding goes after the sign, as in printf.
                    let (sign, rest) = match body.chars().next() {
                        Some(c @ ('-' | '+')) => (c.to_string(), body[1..].to_string()),
                        _ => (String::new(), body.clone()),
                    };
                    body = format!("{sign}{}{rest}", "0".repeat(pad));
                } else {
                    body = format!("{}{body}", " ".repeat(pad));
                }
            }
        }
        out.push_str(&body);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_format_is_printed_like_printf() {
        let f = |v: f64| Some(PropValue::Float(v));
        assert_eq!(format_value("%5.0f Kts", f(120.4).as_ref()), "  120 Kts");
        assert_eq!(format_value("%7.2f", f(-3.5).as_ref()), "  -3.50");
        assert_eq!(format_value("ALT %03d", f(70.6).as_ref()), "ALT 071");
        assert_eq!(format_value("%4.2f g", f(1.5).as_ref()), "1.50 g");
        assert_eq!(format_value("%.0f0", f(250.4).as_ref()), "2500");
        assert_eq!(format_value("%d", f(-12.7).as_ref()), "-13");
        assert_eq!(format_value("%-5.0f|", f(7.0).as_ref()), "7    |");
        assert_eq!(format_value("100%%", None), "100%");
        // A format with no conversion is literal text (FG's "(TO)" labels).
        assert_eq!(format_value("(TO)", None), "(TO)");
        assert_eq!(
            format_value("%5s", Some(&PropValue::String("LOWI".into()))),
            " LOWI"
        );
    }
}

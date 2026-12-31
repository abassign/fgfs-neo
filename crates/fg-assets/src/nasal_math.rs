//! # Mechanism: the `math` module (`simgear/nasal/mathlib.c`)
//!
//! `fgdata`'s libraries and every aircraft use `math.*`: `math.round`,
//! `math.acos` (in **degrees**, not radians — the C library converts),
//! `math.pi`, `math.mod`, `math.clamp`. The angles and the names are the C
//! ones, because the scripts were written against them.
//!
//! Contract: `math.<name>(…)` takes and returns numbers; a missing argument is
//! `0` (Nasal's `naNumValue`), and the trigonometric functions work in
//! **degrees** (`mathlib.c` multiplies by 180/π).
//!
//! FG reference: `simgear/nasal/mathlib.c` (`num_*`), `fgdata/Nasal/math.nas`.
//!
//! Verified by: `nasal_host_tests::the_math_module_follows_the_c_library`.
//!
//! Split out of `nasal_host.rs` for ADR 0004 §3: one file per mechanism.

use std::rc::Rc;

use fg_nasal::Value;

/// Funzioni di `mathlib`: nome Nasal → nome del builtin.
pub(in crate::nasal_host) const MATH_FNS: &[(&str, &str)] = &[
    ("abs", "math.abs"),
    ("ceil", "math.ceil"),
    ("floor", "math.floor"),
    ("round", "math.round"),
    ("sgn", "math.sgn"),
    ("sqrt", "math.sqrt"),
    ("pow", "math.pow"),
    ("sin", "math.sin"),
    ("cos", "math.cos"),
    ("tan", "math.tan"),
    ("asin", "math.asin"),
    ("acos", "math.acos"),
    ("atan", "math.atan"),
    ("atan2", "math.atan2"),
    ("log", "math.log"),
    ("ln", "math.ln"),
    ("log10", "math.log10"),
    ("log2", "math.log2"),
    ("sinh", "math.sinh"),
    ("cosh", "math.cosh"),
    ("tanh", "math.tanh"),
    ("clamp", "math.clamp"),
    ("fmod", "math.fmod"),
    ("isnan", "math.isnan"),
    ("exp", "math.exp"),
    ("mod", "math.mod"),
    ("min", "math.min"),
    ("max", "math.max"),
    ("clamp", "math.clamp"),
];

/// Modulo `math` (porting di `simgear/nasal/mathlib.c`): le funzioni della
/// tabella più le due costanti.
pub(in crate::nasal_host) fn math_module() -> Value {
    let mut h = fg_nasal::value::Hash::new();
    for (name, builtin) in MATH_FNS {
        h.set(
            fg_nasal::value::Key::Str(Rc::from(*name)),
            Value::Builtin(builtin),
        );
    }
    for (name, value) in [("pi", std::f64::consts::PI), ("e", std::f64::consts::E)] {
        h.set(fg_nasal::value::Key::Str(Rc::from(name)), Value::Num(value));
    }
    Value::hash(h)
}

/// Porting di `mathlib.c` (le funzioni con nome `num_*`).
pub(in crate::nasal_host) fn math_call(name: &str, args: &[Value]) -> Value {
    let n = |i: usize| args.get(i).and_then(|v| v.to_num_value()).unwrap_or(0.0);
    let r = match name {
        "math.abs" => n(0).abs(),
        "math.ceil" => n(0).ceil(),
        "math.floor" => n(0).floor(),
        "math.round" => {
            // Nasal: round() arrotonda via floor(x + 0.5)
            (n(0) + 0.5).floor()
        }
        "math.sgn" => {
            if n(0) > 0.0 {
                1.0
            } else if n(0) < 0.0 {
                -1.0
            } else {
                0.0
            }
        }
        "math.sqrt" => n(0).sqrt(),
        "math.pow" => n(0).powf(n(1)),
        "math.sin" => n(0).to_radians().sin(),
        "math.cos" => n(0).to_radians().cos(),
        "math.tan" => n(0).to_radians().tan(),
        "math.asin" => n(0).asin().to_degrees(),
        "math.acos" => n(0).acos().to_degrees(),
        "math.atan" => n(0).atan().to_degrees(),
        "math.atan2" => n(0).atan2(n(1)).to_degrees(),
        "math.log" | "math.ln" => n(0).ln(),
        "math.log10" => n(0).log10(),
        "math.log2" => n(0).log2(),
        "math.sinh" => n(0).sinh(),
        "math.cosh" => n(0).cosh(),
        "math.tanh" => n(0).tanh(),
        "math.clamp" => n(0).clamp(n(1).min(n(2)), n(2).max(n(1))),
        // Nasal's math.mod è fmod (segno del dividendo); `fmod` è l'alias di FG
        "math.fmod" => n(0) % n(1),
        "math.isnan" => {
            if n(0).is_nan() {
                1.0
            } else {
                0.0
            }
        }
        "math.exp" => n(0).exp(),
        "math.mod" => {
            let (a, b) = (n(0), n(1));
            if b == 0.0 {
                0.0
            } else {
                a - b * (a / b).floor()
            }
        }
        "math.min" => n(0).min(n(1)),
        "math.max" => n(0).max(n(1)),
        _ => return Value::Nil,
    };
    Value::Num(r)
}

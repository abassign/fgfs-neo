//! `nasal-rs` — esegue uno script Nasal, come `nasal-bin` di SimGear.
//!
//! Serve per il confronto differenziale con il C:
//!
//! ```bash
//! nasal-rs script.nas [argomenti…]      # come: nasal-bin script.nas …
//! ```
//!
//! L'uscita di `print()` va su stdout, gli errori su stderr con il formato di
//! `nasal-bin` (`Runtime error: … at file, line N`).

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--parse-only`: valida la sintassi senza eseguire (per i .nas degli aerei)
    let parse_only = args.first().is_some_and(|a| a == "--parse-only");
    if parse_only {
        args.remove(0);
    }
    let Some(script) = args.first() else {
        eprintln!("nasal: must specify a script to run");
        return ExitCode::FAILURE;
    };
    let src = match std::fs::read_to_string(script) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("nasal: could not open input file: {script}: {e}");
            return ExitCode::FAILURE;
        }
    };

    if parse_only {
        return match fg_nasal::parse(&src) {
            Ok(_) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("Parse error: {} at line {}", e.msg, e.line);
                ExitCode::FAILURE
            }
        };
    }

    let script_args: Vec<fg_nasal::Value> =
        args[1..].iter().map(|a| fg_nasal::Value::str(a)).collect();

    let mut it = fg_nasal::Interp::new();
    match it.run_source(&src, script, script_args) {
        Ok(_) => {
            print!("{}", it.out);
            ExitCode::SUCCESS
        }
        Err(fg_nasal::EvalErr::Return(_)) => {
            print!("{}", it.out);
            ExitCode::SUCCESS
        }
        Err(fg_nasal::EvalErr::Error(e)) => {
            let e = *e;
            // L'uscita prodotta prima dell'errore va comunque emessa, come fa
            // nasal-bin (print scrive subito su stdout).
            print!("{}", it.out);
            // `render()` include la pila delle chiamate ("called from: …"),
            // come il `nasal-bin` del C: stesso testo, stessa diagnosi.
            eprintln!("{}", e.render());
            ExitCode::FAILURE
        }
    }
}

//! Diagnostic probe for FG's `/PropertyTreeMirror` websocket.
//!
//! Connects, prints what the initial `created` batch cost (bytes on the wire
//! are not exposed, but node count and time are), then prints one line per
//! second with the deltas FG pushed. Useful to compare with the httpd
//! `/json/?d=N` polling that the live viewer used before (C70).
//!
//! ```bash
//! cargo run -p fg-sim --bin mirror-probe -- 127.0.0.1:8080 / 10
//! #                                         host:port        path  seconds
//! ```

use std::time::{Duration, Instant};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let addr = args.next().unwrap_or_else(|| "127.0.0.1:8080".into());
    let path = args.next().unwrap_or_else(|| "/".into());
    let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);

    let t0 = Instant::now();
    let mut mirror = fg_sim::PropertyMirror::connect(&addr, &path, Duration::from_secs(10))?;
    println!(
        "mirror {addr}{path}: {} proprieta' in {:.1} ms",
        mirror.tree().len(),
        t0.elapsed().as_secs_f64() * 1000.0
    );

    // A handful of state values, to show that the tree is the real one.
    let st = mirror.snapshot();
    match st {
        Ok(s) => println!(
            "stato: lat={:.7} lon={:.7} alt={:.1} m hdg={:.1}° pitch={:.1}° roll={:.1}°",
            s.state.lat_deg,
            s.state.lon_deg,
            s.state.alt_m,
            s.state.heading_deg,
            s.state.pitch_deg,
            s.state.roll_deg
        ),
        Err(e) => println!("stato: non disponibile ({e})"),
    }

    let start = Instant::now();
    let mut last = Instant::now();
    let (mut created, mut changed, mut removed, mut messages) = (0usize, 0usize, 0usize, 0u64);
    while start.elapsed() < Duration::from_secs(seconds) {
        let d = mirror.poll(Duration::from_millis(100))?;
        created += d.created;
        changed += d.changed;
        removed += d.removed;
        messages = mirror.tree().messages();
        if last.elapsed() >= Duration::from_secs(1) {
            println!(
                "t={:>2.0}s props={:<6} msg={:<5} (+{created} ~{changed} -{removed}) {} kB",
                start.elapsed().as_secs_f64(),
                mirror.tree().len(),
                messages,
                mirror.bytes_read() / 1024
            );
            last = Instant::now();
        }
        if mirror.is_closed() {
            println!("FG ha chiuso la connessione");
            break;
        }
    }
    let bytes = mirror.bytes_read();
    println!(
        "totale: {messages} messaggi, +{created} ~{changed} -{removed}, {} props finali, \
         {} kB in {:.1} s ({:.1} kB/s)",
        mirror.tree().len(),
        bytes / 1024,
        start.elapsed().as_secs_f64(),
        bytes as f64 / 1024.0 / start.elapsed().as_secs_f64().max(0.001)
    );
    Ok(())
}

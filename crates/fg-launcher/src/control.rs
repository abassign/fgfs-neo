//! Control tab: FGFS control devices and virtual controls (live viewer).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Result, bail};
use serde_json::{Value, json};

/// `GET /api/devices` — proxy of the viewer's `devices` command.
pub fn api_devices() -> Value {
    let Some(lines) = crate::viewer_api_lines("devices") else {
        return json!({"live": false, "devices": []});
    };
    let text = lines.join("");
    if let Some(rest) = text.strip_prefix("error:") {
        return json!({"live": true, "devices": [], "error": rest.trim()});
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(mut value) => {
            if let Some(o) = value.as_object_mut() {
                o.insert("live".into(), Value::Bool(true));
            }
            value
        }
        Err(e) => json!({"live": true, "error": format!("risposta devices non valida: {e}")}),
    }
}

struct ControlConn {
    reader: BufReader<TcpStream>,
}

/// One persistent connection to the viewer control socket: the calibrator and
/// the virtual axes send many commands while dragging, and a fresh TCP connect
/// per command adds latency. Retries once if the viewer restarted.
fn viewer_control(line: &str) -> Option<String> {
    static CONN: OnceLock<Mutex<Option<ControlConn>>> = OnceLock::new();
    let conn = CONN.get_or_init(|| Mutex::new(None));
    for _ in 0..2 {
        let mut guard = conn.lock().ok()?;
        if guard.is_none() {
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], crate::VIEWER_API_PORT));
            let stream = TcpStream::connect_timeout(&addr, Duration::from_millis(300)).ok()?;
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
            *guard = Some(ControlConn {
                reader: BufReader::new(stream),
            });
        }
        let conn = guard.as_mut()?;
        if conn
            .reader
            .get_mut()
            .write_all(format!("{line}\n").as_bytes())
            .is_err()
            || conn.reader.get_mut().flush().is_err()
        {
            *guard = None;
            continue;
        }
        let mut answer = String::new();
        match conn.reader.read_line(&mut answer) {
            Ok(0) | Err(_) => {
                *guard = None;
            }
            Ok(_) => return Some(answer.trim().to_string()),
        }
    }
    None
}

/// `POST /api/control` — send one virtual-device action to the viewer.
///
/// Body: `{"device":"virtual","axis":"aileron","value":0.2}` for an axis, or
/// `{"device":"virtual","control":"gear-down","value":1}` for a discrete
/// control. Nothing is cached in the launcher: the live viewer owns the tree.
pub fn api_control(body: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({}));
    // Raw control-socket line (calibrator commands): only the `control` verb.
    if let Some(line) = v.get("line").and_then(Value::as_str) {
        if !line.starts_with("control ") {
            bail!("linea control non valida");
        }
        let Some(answer) = viewer_control(line) else {
            return Ok(
                json!({"ok": false, "live": false, "error": "nessun renderer in esecuzione"}),
            );
        };
        return Ok(json!({"ok": answer == "ok", "live": true, "answer": answer}));
    }
    let device = v.get("device").and_then(Value::as_str).unwrap_or("virtual");
    let value = match v.get("value") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    };
    let line = if let Some(name) = v.get("axis").and_then(Value::as_str) {
        format!("control {device} axis {name} {value}")
    } else if let Some(name) = v.get("control").and_then(Value::as_str) {
        format!("control {device} set {name} {value}")
    } else {
        bail!("serve axis o control");
    };
    let Some(answer) = viewer_control(&line) else {
        return Ok(json!({"ok": false, "live": false, "error": "nessun renderer in esecuzione"}));
    };
    let ok = answer == "ok";
    Ok(json!({"ok": ok, "live": true, "answer": answer}))
}

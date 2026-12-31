//! Server-Sent Events stream for the Control tab (`GET /api/events`).
//!
//! One long-lived HTTP response carrying `data: <json>\n\n` frames, fed by a
//! **persistent** TCP connection to the viewer's control socket (`devices`
//! polled at ~20 Hz). The browser updates the UI in place from the push
//! stream instead of issuing one fetch + one TCP connect per second.
//!
//! Contract: frames are the same JSON as `/api/devices` plus `live:true`; when
//! the viewer is absent a `{"live":false}` frame is sent every 300 ms; the
//! thread ends when the browser disconnects. No third-party dependencies.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::Shared;
use crate::VIEWER_API_PORT;

const HEADER: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache, no-store\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\n\r\n";

/// Serve one SSE client until it disconnects (called from the request thread).
pub fn stream(mut client: TcpStream, _sh: &Arc<Shared>) {
    let _ = client.set_nodelay(true);
    let _ = client.set_write_timeout(Some(Duration::from_secs(2)));
    if client.write_all(HEADER.as_bytes()).is_err() {
        return;
    }
    if client.write_all(b"retry: 500\n\n").is_err() || client.flush().is_err() {
        return;
    }
    let mut viewer: Option<BufReader<TcpStream>> = None;
    loop {
        if viewer.is_none() {
            let addr = std::net::SocketAddr::from(([127, 0, 0, 1], VIEWER_API_PORT));
            if let Ok(stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(200)) {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
                viewer = Some(BufReader::new(stream));
            } else {
                if send(&mut client, &json!({"live": false})).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
        }
        let Some(reader) = viewer.as_mut() else {
            continue;
        };
        if reader.get_mut().write_all(b"devices\n").is_err() {
            viewer = None;
            continue;
        }
        let mut lines = Vec::new();
        let mut terminated = false;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let t = line.trim();
                    if t == "." {
                        terminated = true;
                        break;
                    }
                    if !t.is_empty() {
                        lines.push(t.to_string());
                    }
                }
                Err(_) => break,
            }
        }
        if !terminated {
            viewer = None;
            if send(&mut client, &json!({"live": false})).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        let text = lines.join("");
        let mut value: Value =
            serde_json::from_str(&text).unwrap_or_else(|_| json!({"live": false, "devices": []}));
        if let Some(obj) = value.as_object_mut() {
            obj.insert("live".into(), Value::Bool(true));
        }
        if send(&mut client, &value).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn send(client: &mut TcpStream, value: &Value) -> std::io::Result<()> {
    write!(client, "data: {value}\n\n")?;
    client.flush()
}

//! A tiny control socket for the **live** viewer (C117).
//!
//! The launcher's menus and PUI panels are HTML: without this they could only
//! edit a copy of the property tree, which explains "clicking does nothing even
//! when the aircraft is running". The viewer owns the live tree (and the FDM), so
//! it exposes a line protocol on loopback:
//!
//! ```text
//! set <path> <value>        -> ok | error: <why>
//! run <command> <k>=<v> …   -> ok | error: <why>     (an FG <binding>)
//! get <path>                -> <value>
//! getm <path> <path> …      -> path=value per line, then "."
//! tree [prefix]             -> path=value per line, then "."
//! lights                    -> JSON of the active aircraft lights, then "."
//! ```
//!
//! Line-based on purpose: no HTTP/CORS, no JSON parsing, and `nc` is enough to
//! debug it. Requests are handed to the frame loop through a channel (the tree
//! lives in the event loop thread), so nothing here touches shared state.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

/// One request from a client, with the channel used to answer it.
pub struct Request {
    pub line: String,
    pub reply: Sender<String>,
}

/// Start the control server. `port == 0` disables it.
pub fn spawn(port: u16) -> anyhow::Result<Option<Receiver<Request>>> {
    if port == 0 {
        return Ok(None);
    }
    let listener = TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("control socket 127.0.0.1:{port}: {e}"))?;
    let (tx, rx) = channel::<Request>();
    std::thread::Builder::new()
        .name("fgviewer-api".into())
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let tx = tx.clone();
                std::thread::Builder::new()
                    .name("fgviewer-api-client".into())
                    .spawn(move || serve(stream, tx))
                    .ok();
            }
        })?;
    log::info!("control socket on 127.0.0.1:{port} (set/run/get/tree)");
    Ok(Some(rx))
}

fn serve(stream: TcpStream, tx: Sender<Request>) {
    stream.set_nodelay(true).ok();
    stream.set_read_timeout(Some(Duration::from_secs(30))).ok();
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (reply_tx, reply_rx) = channel::<String>();
        if tx
            .send(Request {
                line: line.to_string(),
                reply: reply_tx,
            })
            .is_err()
        {
            break;
        }
        // The frame loop answers on the next drain; a slow frame must not hang the
        // client forever.
        let answer = reply_rx
            .recv_timeout(Duration::from_millis(1500))
            .unwrap_or_else(|_| "error: no answer from the viewer".into());
        if writeln!(writer, "{answer}").is_err() {
            break;
        }
    }
}

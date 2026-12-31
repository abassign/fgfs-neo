//! # Mechanism: who owns a listening TCP port on this machine (Linux /proc)
//!
//! `--restart` has to stop the launcher that is answering on its port even when
//! that process was started from another checkout (or a copy in the Trash):
//! matching `/proc/<pid>/exe` against our own binary sees nothing, and the bind
//! then fails with "porta già in uso". The kernel knows the owner: the listening
//! socket inode in `/proc/net/tcp{,6}`, then the `/proc/*/fd` symlink that
//! `socket:[inode]` points at.
//!
//! Contract: `pid_listening_on(port)` returns the pid whose socket is in LISTEN
//! state on `127.0.0.1:<port>` (IPv4 or IPv6), `None` when no process owns it
//! or `/proc` is not readable. Read-only: it never signals anything.

use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

pub fn pid_listening_on(port: u16) -> Option<u32> {
    scan(port, Some(std::process::id()))
}

fn scan(port: u16, skip: Option<u32>) -> Option<u32> {
    let port_hex = format!(":{port:04X}");
    let mut inodes: Vec<String> = Vec::new();
    for file in ["/proc/net/tcp", "/proc/net/tcp6"] {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() < 10 {
                continue;
            }
            // sl local_address rem_address st … timeout inode
            if cols[3] != "0A" || !cols[1].ends_with(&port_hex) {
                continue;
            }
            if cols[9] != "0" {
                inodes.push(cols[9].to_string());
            }
        }
    }
    if inodes.is_empty() {
        return None;
    }
    let mut pids: Vec<u32> = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return None;
    };
    for entry in dir.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if Some(pid) == skip {
            continue;
        }
        let fd_dir = PathBuf::from(format!("/proc/{pid}/fd"));
        let Ok(fds) = std::fs::read_dir(&fd_dir) else {
            continue;
        };
        for fd in fds.flatten() {
            let Ok(link) = std::fs::read_link(fd.path()) else {
                continue;
            };
            let text = link.to_string_lossy();
            if let Some(rest) = text.strip_prefix("socket:[")
                && let Some(inode) = rest.strip_suffix(']')
                && inodes.iter().any(|i| i == inode)
            {
                pids.push(pid);
                break;
            }
        }
    }
    pids.sort_unstable();
    pids.first().copied()
}

/// Does **our** launcher answer on `port`? A raw `GET /api/state` and a look for
/// the two fields only this page has: no dependency, and a busy port belonging to
/// something else is told apart from a launcher already running (C124).
pub fn launcher_answers(port: u16) -> bool {
    use std::io::{Read, Write};
    let Ok(mut stream) = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}")
            .parse()
            .unwrap_or_else(|_| "127.0.0.1:1".parse().unwrap()),
        Duration::from_millis(400),
    ) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    if stream
        .write_all(b"GET /api/state HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut body = String::new();
    if stream.read_to_string(&mut body).is_err() {
        return false;
    }
    body.contains("\"aircraft\"") && body.contains("\"presets\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_process_owning_a_listening_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Without the self filter the scan must name this process from /proc.
        assert_eq!(scan(port, None), Some(std::process::id()));
        // The public entry point excludes the caller (a launcher never kills
        // itself through its own port).
        assert_eq!(pid_listening_on(port), None);
        drop(listener);
    }
}

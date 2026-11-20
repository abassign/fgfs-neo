//! # Mechanism: the OS side of running a child process
//!
//! Ports, stale processes, `PR_SET_PDEATHSIG`, the cache root, symlinks and
//! `LD_LIBRARY_PATH`: everything here is about the **host**, not about JSBSim.
//! It is the part an in-process FDM (ADR 0002) deletes as a whole.
//!
//! Invariants:
//! * `die_with_parent` runs after `fork`: async-signal-safe calls only, no
//!   allocation, no locks, `_exit` not `exit` (ADR 0003);
//! * `port_in_use` **connects** for TCP: a TIME-WAIT entry is not "in use";
//! * `kill_stale_jsbsim` matches only our own cache prefix.
//!
//! Quarantine: JS-06 in `docs/compat-ledger.md`.

use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::Context;

/// Ask the kernel to kill the child when **we** die, whatever kills us.
///
/// Without it a renderer terminated by a signal (or `Ctrl+C`) leaves a JSBSim
/// that keeps the ports and keeps writing its CSV stream: the next session then
/// receives two simulations interleaved (C126), and only `kill_stale_jsbsim` on
/// the next start cleans it up. `PR_SET_PDEATHSIG` removes the cause instead.
///
/// Linux only; invariants in `docs/adr/0003-jsbsim-dies-with-the-viewer.md`.
#[cfg(target_os = "linux")]
pub(super) fn die_with_parent(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the forked child between `fork` and `exec`,
    // where Rust allows only async-signal-safe calls: `prctl` and `getppid` are
    // syscalls, `_exit` runs no destructor, and `io::Error::last_os_error`
    // allocates nothing. No state of ours is touched.
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // The parent may already be gone between `fork` and `prctl`: the
            // signal would never arrive, so leave now.
            if libc::getppid() == 1 {
                libc::_exit(0);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn die_with_parent(_command: &mut Command) {}

/// Kill JSBSim processes of **this user** started by this renderer for this
/// aircraft, whatever ports they were given.
///
/// A renderer terminated by a signal cannot run `Drop`, so its child stays
/// alive. Two damages, not one: the ports stay taken (the next session then fails
/// with "port already in use"), **and** a stale FDM keeps sending its CSV stream
/// to the same UDP ports — the new session receives datagrams interleaved from two
/// simulations, so animated values jump between two states (reported as "the
/// starter cover opens instantly instead of slowly", C126). Matching on our own
/// cache prefix (`<cache>/fg-renderer/jsbsim/<aircraft>-…`) keeps this safe: no
/// other JSBSim is touched.
pub(super) fn kill_stale_jsbsim(prefix: &Path) -> usize {
    let prefix = prefix.to_string_lossy().to_string();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return 0;
    };
    let mut killed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if pid == std::process::id() {
            continue;
        }
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let text = String::from_utf8_lossy(&cmdline).replace('\0', " ");
        if text.contains("JSBSim") && text.contains(&prefix) {
            // SIGTERM: JSBSim exits on its own, no need to escalate.
            let _ = std::process::Command::new("kill")
                .arg("-TERM")
                .arg(pid.to_string())
                .status();
            killed += 1;
        }
    }
    if killed > 0 {
        std::thread::sleep(Duration::from_millis(400));
    }
    killed
}

/// Read one line, polling until `max` elapsed (`ZERO` = non-blocking).
///
/// The stream is non-blocking, so a `read_line` returning `WouldBlock` just
/// means "no reply yet": sleep 200 µs and retry until the deadline.
pub(super) fn read_line_within(
    reader: &mut BufReader<TcpStream>,
    max: Duration,
) -> anyhow::Result<Option<String>> {
    let start = Instant::now();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => anyhow::bail!("JSBSim closed the control socket"),
            Ok(_) => return Ok(Some(line.trim().to_string())),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if start.elapsed() >= max {
                    return Ok(None);
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            Err(e) => return Err(e).context("lettura dal socket dei comandi JSBSim"),
        }
    }
}

/// Is a local port already bound by someone else?
pub(super) fn port_in_use(port: u16) -> bool {
    // TCP: **connect**, do not bind. A killed process leaves a TIME-WAIT entry on
    // its listening port and `TcpListener::bind` (std does not set SO_REUSEADDR)
    // then reports "in use" for a minute, refusing to start the next run for no
    // reason. A connect succeeds only if something is really listening.
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let tcp = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_ok();
    // UDP has no connections: binding is the check.
    let udp = std::net::UdpSocket::bind(addr).is_err();
    tcp || udp
}

pub(super) fn link_dir_xml(from: &Path, to: &Path) -> anyhow::Result<()> {
    let Ok(entries) = std::fs::read_dir(from) else {
        return Ok(()); // an aircraft may have no Systems/ of its own
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("xml") {
            continue;
        }
        let target = to.join(entry.file_name());
        if !target.exists() {
            symlink(&path, &target)?;
        }
    }
    Ok(())
}

pub(super) fn symlink(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::os::unix::fs::symlink(from, to)
        .with_context(|| format!("symlink {} -> {}", to.display(), from.display()))
}

pub(super) fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub(super) fn cache_root() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("fg-renderer/jsbsim")
}

/// `LD_LIBRARY_PATH` for FlightGear's JSBSim binary: it links SimGear/OSG from
/// the same install tree (`<prefix>/openscenegraph/lib`, `<prefix>/simgear/lib`).
pub(super) fn library_path(binary: &Path) -> Option<String> {
    let install = binary.parent()?.parent()?; // <prefix>/bin/JSBSim
    let mut dirs = Vec::new();
    for sub in ["simgear/lib", "openscenegraph/lib"] {
        let dir = install.join(sub);
        if dir.is_dir() {
            dirs.push(dir.display().to_string());
        }
    }
    if dirs.is_empty() {
        return None;
    }
    if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
        dirs.push(existing.to_string_lossy().into_owned());
    }
    Some(dirs.join(":"))
}

//! Linux input discovery and the legacy joystick (`/dev/input/js*`) adapter.
//!
//! Reference: kernel `Documentation/input/joydev/joystick-api.rst` (`struct
//! js_event`, 8 bytes on little-endian Linux: time u32, value i16, type u8,
//! number u8) and `/proc/bus/input/devices` (`N: Name=`, `H: Handlers=`).
//!
//! Contract: discovery is read-only and never blocks; a joystick source reads
//! in a background thread and queues normalized events; no `unsafe`.

use std::fs::File;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::thread;

use super::{DeviceInfo, DeviceKind, InputEvent, InputSource, JsShared, JsState, Transport};

pub(crate) fn discover() -> Vec<DeviceInfo> {
    let text = std::fs::read_to_string("/proc/bus/input/devices").unwrap_or_default();
    let mut out = parse_proc_devices(&text);
    // `/dev/input/js*` may exist even if it was absent from /proc (or the
    // reverse); add any missing joystick node.
    if let Ok(dir) = std::fs::read_dir("/dev/input") {
        for entry in dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(n) = name.strip_prefix("js") else {
                continue;
            };
            let path = format!("/dev/input/{name}");
            if out.iter().any(|d| d.path.as_deref() == Some(path.as_str())) {
                continue;
            }
            let name = std::fs::read_to_string(format!("/sys/class/input/{name}/device/name"))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Joystick js{n}"));
            out.push(DeviceInfo {
                id: format!("js:{n}"),
                name,
                kind: DeviceKind::Joystick,
                transport: Transport::Local,
                path: Some(path),
                status: String::new(),
                readable: false,
            });
        }
    }
    out
}

/// Classify `/proc/bus/input/devices` blocks into FG-relevant devices.
pub(crate) fn parse_proc_devices(text: &str) -> Vec<DeviceInfo> {
    let mut out = Vec::new();
    let mut name = String::new();
    let mut handlers = String::new();
    let flush = |name: &mut String, handlers: &mut String, out: &mut Vec<DeviceInfo>| {
        if name.is_empty() && handlers.is_empty() {
            return;
        }
        let handlers = std::mem::take(handlers);
        let nm = std::mem::take(name);
        let has = |h: &str| handlers.split_whitespace().any(|x| x == h);
        let js = handlers
            .split_whitespace()
            .find_map(|h| h.strip_prefix("js").and_then(|n| n.parse::<u32>().ok()));
        let kind = if let Some(n) = js {
            Some((
                DeviceKind::Joystick,
                Some(format!("/dev/input/js{n}")),
                format!("js:{n}"),
            ))
        } else if has("mouse") || handlers.split_whitespace().any(|x| x.starts_with("mouse")) {
            Some((DeviceKind::Mouse, None, format!("mouse:{nm}")))
        } else if has("kbd") {
            Some((DeviceKind::Keyboard, None, format!("kbd:{nm}")))
        } else {
            None
        };
        if let Some((kind, path, id)) = kind {
            let readable = path
                .as_deref()
                .map(|p| File::open(p).is_ok())
                .unwrap_or(true);
            out.push(DeviceInfo {
                id,
                name: nm,
                kind,
                transport: Transport::Local,
                path,
                status: String::new(),
                readable,
            });
        }
    };
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("N: Name=") {
            name = v.trim().trim_matches('"').to_string();
        } else if let Some(v) = line.strip_prefix("H: Handlers=") {
            handlers = v.trim().to_string();
        } else if line.trim().is_empty() {
            flush(&mut name, &mut handlers, &mut out);
        }
    }
    flush(&mut name, &mut handlers, &mut out);
    out
}

/// Open a joystick node and read it from a background thread.
pub(crate) fn open_joystick(path: Option<&str>) -> Option<Box<dyn InputSource>> {
    let path = path?;
    let mut file = File::open(path).ok()?;
    let shared: JsShared = Arc::new(Mutex::new(JsState::default()));
    let thread_shared = shared.clone();
    thread::Builder::new()
        .name("fg-joystick".into())
        .spawn(move || {
            let mut buf = [0u8; 8];
            loop {
                if file.read_exact(&mut buf).is_err() {
                    break;
                }
                if let Some(ev) = parse_js_event(&buf) {
                    if let Ok(mut state) = thread_shared.lock() {
                        state.events.push(ev);
                    }
                }
            }
        })
        .ok()?;
    Some(Box::new(JsSource { shared }))
}

pub(crate) fn parse_js_event(buf: &[u8; 8]) -> Option<InputEvent> {
    let value = i16::from_le_bytes([buf[4], buf[5]]);
    let kind = buf[6] & 0x7f;
    let number = u32::from(buf[7]);
    match kind {
        1 => Some(InputEvent::Button {
            index: number,
            pressed: value != 0,
        }),
        2 => Some(InputEvent::Axis {
            index: number,
            value: f32::from(value) / 32767.0,
        }),
        _ => None,
    }
}

struct JsSource {
    shared: JsShared,
}

impl InputSource for JsSource {
    fn poll(&mut self) -> Vec<InputEvent> {
        self.shared
            .lock()
            .map(|mut s| std::mem::take(&mut s.events))
            .unwrap_or_default()
    }
}

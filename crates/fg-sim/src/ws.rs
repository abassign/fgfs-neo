//! Minimal RFC 6455 WebSocket client (text frames only).
//!
//! FG's httpd exposes two websockets (`flightgear/src/Network/http/`):
//! `/PropertyListener` (per-property listeners) and `/PropertyTreeMirror/<path>`
//! (a mirror of a property subtree with deltas). The renderer only needs the
//! second one, and it only *receives* text frames, so this client implements
//! the pieces actually used: handshake, unmasked server frames, masked client
//! text, ping/pong and close. No TLS, no extensions.
//!
//! Why not a crate: one more dependency (tungstenite + sha1 + base64 + tls
//! stack) for ~250 lines, and FG's httpd is plain `ws://` on localhost. The
//! handshake needs SHA-1 and base64, both implemented here (encode-only).

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, anyhow, bail};

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// A connected websocket. Frames are read incrementally: a poll that times out
/// in the middle of a frame keeps the partial bytes for the next call.
pub struct WsClient {
    stream: TcpStream,
    /// Bytes received but not yet consumed by a complete frame.
    pending: Vec<u8>,
    /// Payload of a fragmented message in progress (opcode 1/2 + continuations).
    fragments: Vec<u8>,
    /// The HKDF-ish secret for client masks (see [`mask_key`]).
    rng: u64,
    /// Bytes received so far (diagnostics: payload size on the wire).
    bytes: u64,
    closed: bool,
    /// Where we connected, for error messages.
    what: String,
}

impl WsClient {
    /// Connect to `host:port` and open the websocket at `path`.
    ///
    /// `timeout` bounds connect, handshake and every subsequent read.
    pub fn connect(addr: &str, path: &str, timeout: Duration) -> anyhow::Result<Self> {
        let what = format!("ws://{addr}{path}");
        let socket_addr = addr
            .to_socket_addrs()
            .with_context(|| format!("indirizzo [{addr}] non risolvibile"))?
            .next()
            .ok_or_else(|| anyhow!("nessun indirizzo per [{addr}]"))?;
        let stream = TcpStream::connect_timeout(&socket_addr, timeout)
            .with_context(|| format!("connessione websocket a {what}"))?;
        stream
            .set_read_timeout(Some(timeout))
            .context("set_read_timeout")?;
        stream
            .set_write_timeout(Some(timeout))
            .context("set_write_timeout")?;
        stream.set_nodelay(true).ok();

        let mut ws = Self {
            stream,
            pending: Vec::new(),
            fragments: Vec::new(),
            rng: seed(),
            bytes: 0,
            closed: false,
            what,
        };
        ws.handshake(addr, path, timeout)?;
        Ok(ws)
    }

    fn handshake(&mut self, addr: &str, path: &str, timeout: Duration) -> anyhow::Result<()> {
        let mut key_bytes = [0u8; 16];
        for (i, byte) in key_bytes.iter_mut().enumerate() {
            self.rng = mask_key(self.rng);
            *byte = (self.rng >> (8 * (i % 8))) as u8;
        }
        let key = base64(&key_bytes);
        let host = if addr.contains(':') {
            addr.to_string()
        } else {
            format!("{addr}:80")
        };
        let request = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {key}\r\n\
             Sec-WebSocket-Version: 13\r\n\
             \r\n"
        );
        self.stream
            .write_all(request.as_bytes())
            .with_context(|| format!("handshake {}", self.what))?;

        // Read until the end of the headers; only those bytes are the
        // handshake, anything after them is the first frame.
        let deadline = Instant::now() + timeout;
        let mut header = Vec::new();
        loop {
            if let Some(end) = find(&header, b"\r\n\r\n") {
                let rest = header.split_off(end + 4);
                self.pending.extend_from_slice(&rest);
                break;
            }
            if Instant::now() >= deadline {
                bail!("timeout nell'handshake di {}", self.what);
            }
            // NOTE: read into a fixed slice, not into the Vec (`Read` for
            // `&mut [u8]` would write 0 bytes into an empty Vec).
            let mut chunk = [0u8; 2048];
            let n = self
                .stream
                .read(&mut chunk)
                .with_context(|| format!("handshake {}", self.what))?;
            header.extend_from_slice(&chunk[..n]);
            if n == 0 {
                bail!("connessione chiusa durante l'handshake di {}", self.what);
            }
            if header.len() > 16 * 1024 {
                bail!("risposta di handshake troppo lunga per {}", self.what);
            }
        }

        let text = String::from_utf8_lossy(&header).to_string();
        let mut lines = text.split("\r\n");
        let status = lines.next().unwrap_or_default();
        if !status.contains(" 101") {
            bail!("{}: atteso 101, ricevuto {status:?}", self.what);
        }
        let mut accept_ok = false;
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            if name.eq_ignore_ascii_case("sec-websocket-accept") {
                let expected = base64(&sha1(format!("{key}{GUID}").as_bytes()));
                accept_ok = value.trim() == expected;
            }
        }
        if !accept_ok {
            bail!("{}: Sec-WebSocket-Accept non valido", self.what);
        }
        Ok(())
    }

    /// Read the text messages that arrive within `timeout`, in order.
    ///
    /// Each message is returned as soon as it is complete; whatever is already
    /// buffered is drained first (a burst of FG deltas is one call per frame).
    /// Control frames are handled internally: ping is answered, close marks the
    /// client as closed. An empty vector means "nothing new", which is the
    /// normal case for a property mirror.
    pub fn poll_texts(&mut self, timeout: Duration) -> anyhow::Result<Vec<String>> {
        if self.closed {
            return Ok(Vec::new());
        }
        let deadline = Instant::now() + timeout;
        let mut texts = Vec::new();
        loop {
            self.drain_frames(&mut texts)?;
            if self.closed || Instant::now() >= deadline {
                return Ok(texts);
            }
            // With a message in hand FG's batch is usually not finished (one
            // read can split `created`+`changed`): give the rest of the burst a
            // couple of milliseconds instead of blocking for `timeout` again.
            let left = deadline.saturating_duration_since(Instant::now());
            let left = if texts.is_empty() {
                left
            } else {
                left.min(Duration::from_millis(2))
            };
            self.stream
                .set_read_timeout(Some(left.min(Duration::from_millis(250))))
                .context("set_read_timeout")?;
            let mut chunk = [0u8; 16 * 1024];
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    self.closed = true;
                    return Ok(texts);
                }
                Ok(n) => {
                    self.bytes += n as u64;
                    self.pending.extend_from_slice(&chunk[..n]);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    return Ok(texts);
                }
                Err(e) => {
                    return Err(e).with_context(|| format!("lettura da {}", self.what));
                }
            }
        }
    }

    /// Parse as many frames as possible from `pending`, appending texts to
    /// `texts`.
    fn drain_frames(&mut self, texts: &mut Vec<String>) -> anyhow::Result<()> {
        loop {
            let Some((frame, used)) = parse_frame(&self.pending)? else {
                return Ok(());
            };
            self.pending.drain(..used);
            match frame.opcode {
                0x0..=0x2 => {
                    if frame.fin {
                        let mut message = std::mem::take(&mut self.fragments);
                        message.extend_from_slice(&frame.payload);
                        match String::from_utf8(message) {
                            Ok(text) => texts.push(text),
                            Err(e) => {
                                bail!("{}: testo non UTF-8 ({e})", self.what);
                            }
                        }
                    } else {
                        self.fragments.extend_from_slice(&frame.payload);
                    }
                }
                0x8 => {
                    self.closed = true;
                    return Ok(());
                }
                0x9 => {
                    // ping -> pong, echoing the payload (RFC 6455 §5.5.3)
                    self.write_frame(0xA, &frame.payload)?;
                }
                0xA => {}
                other => bail!("{}: opcode websocket non gestito {other:#x}", self.what),
            }
        }
    }

    /// Send a text message (client frames are always masked).
    pub fn send_text(&mut self, text: &str) -> anyhow::Result<()> {
        self.write_frame(0x1, text.as_bytes())
    }

    pub fn send_ping(&mut self, payload: &[u8]) -> anyhow::Result<()> {
        self.write_frame(0x9, payload)
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Payload+header bytes received on this connection (diagnostics).
    pub fn bytes_read(&self) -> u64 {
        self.bytes
    }

    fn write_frame(&mut self, opcode: u8, payload: &[u8]) -> anyhow::Result<()> {
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | opcode); // FIN + opcode
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | len as u8);
        } else if len < 65_536 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        self.rng = mask_key(self.rng);
        // RFC 6455: 4-byte mask key (not 8 — u64::to_be_bytes would shift the
        // payload by four bytes and every server would read garbage).
        let mask = (self.rng as u32).to_be_bytes();
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.stream
            .write_all(&frame)
            .with_context(|| format!("scrittura su {}", self.what))
    }
}

struct Frame {
    fin: bool,
    opcode: u8,
    /// Owned: the parser borrows the receive buffer, which is then drained.
    payload: Vec<u8>,
}

/// Parse one frame at the start of `buf`; `None` when it is still incomplete.
///
/// Server frames must be unmasked (RFC 6455 §5.1); a masked frame is a
/// protocol error and is rejected instead of being silently accepted.
fn parse_frame(buf: &[u8]) -> anyhow::Result<Option<(Frame, usize)>> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let fin = buf[0] & 0x80 != 0;
    let opcode = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    let mut len = u64::from(buf[1] & 0x7f);
    let mut offset = 2;
    if len == 126 {
        if buf.len() < offset + 2 {
            return Ok(None);
        }
        len = u64::from(u16::from_be_bytes([buf[offset], buf[offset + 1]]));
        offset += 2;
    } else if len == 127 {
        if buf.len() < offset + 8 {
            return Ok(None);
        }
        let mut raw = [0u8; 8];
        raw.copy_from_slice(&buf[offset..offset + 8]);
        len = u64::from_be_bytes(raw);
        offset += 8;
    }
    if masked {
        bail!("frame websocket mascherato dal server (non ammesso)");
    }
    // ... and the payload must fit in memory before allocating.
    let len = usize::try_from(len).map_err(|_| anyhow!("frame websocket troppo grande"))?;
    if buf.len() < offset + len {
        return Ok(None);
    }
    Ok(Some((
        Frame {
            fin,
            opcode,
            payload: buf[offset..offset + len].to_vec(),
        },
        offset + len,
    )))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x2545_F491_4F6C_DD1D);
    nanos ^ (u64::from(std::process::id()) << 32)
}

/// SplitMix64: cheap, dependency-free pseudo-random step for mask keys.
///
/// Client masks only need to be unpredictable enough to defeat cache
/// poisoning (RFC 6455 §10.3); the traffic is localhost plain text.
fn mask_key(state: u64) -> u64 {
    let mut z = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Standard base64 (RFC 4648, with padding).
fn base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[(n >> 18) as usize & 0x3f] as char);
        out.push(ALPHABET[(n >> 12) as usize & 0x3f] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 0x3f] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 0x3f] as char
        } else {
            '='
        });
    }
    out
}

/// SHA-1 (FIPS 180-4), used only for the handshake key.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for block in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[test]
    fn sha1_matches_known_vectors() {
        let hex = |d: [u8; 20]| d.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(
            hex(sha1(b"")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709",
            "SHA-1 vuoto"
        );
        assert_eq!(
            hex(sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d",
            "SHA-1 di abc"
        );
        // 56-byte input: exercises the padding that adds a whole block.
        assert_eq!(
            hex(sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(
            base64(b"the quick brown fox"),
            "dGhlIHF1aWNrIGJyb3duIGZveA=="
        );
    }

    #[test]
    fn frame_roundtrip_and_masking() {
        // one text frame produced by write_frame (masked, as a client does),
        // then unmasked so the parser accepts it like a server one
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            assert!(head.contains("Sec-WebSocket-Key"), "richiesta: {head}");
            let key = head
                .lines()
                .find_map(|l| l.strip_prefix("Sec-WebSocket-Key: "))
                .unwrap()
                .trim()
                .to_string();
            let accept = base64(&sha1(format!("{key}{GUID}").as_bytes()));
            let mut stream = reader.into_inner();
            write!(
                stream,
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\
                 Connection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
            )
            .unwrap();
            // fragmented message: "he" + "llo"
            stream.write_all(&frame(0x01, false, b"he")).unwrap();
            stream.write_all(&frame(0x00, true, b"llo")).unwrap();
            // a ping with payload, then a large (126+) message
            stream.write_all(&frame(0x09, true, b"pong-me")).unwrap();
            let big = "x".repeat(200);
            stream
                .write_all(&frame(0x01, true, big.as_bytes()))
                .unwrap();
            stream.flush().unwrap();
            // read the pong the client must send back (masked: header +
            // 4-byte key + 7 payload bytes)
            let mut buf = [0u8; 32];
            let n = stream.read(&mut buf).unwrap();
            assert_eq!(buf[0], 0x8A, "atteso pong");
            assert_eq!(buf[1], 0x80 | 7, "pong mascherato da 7 byte");
            assert_eq!(n, 2 + 4 + 7);
            let mask = [buf[2], buf[3], buf[4], buf[5]];
            let payload: Vec<u8> = buf[6..n]
                .iter()
                .enumerate()
                .map(|(i, b)| b ^ mask[i % 4])
                .collect();
            assert_eq!(payload, b"pong-me", "il pong rimanda il payload del ping");
        });

        let mut ws = WsClient::connect(&addr.to_string(), "/probe", Duration::from_secs(2))
            .expect("handshake");
        let texts = ws.poll_texts(Duration::from_secs(2)).expect("frames");
        assert_eq!(texts, vec!["hello".to_string(), "x".repeat(200)]);
        handle.join().unwrap();
    }

    #[test]
    fn partial_frame_is_kept() {
        let mut buf: Vec<u8> = frame(0x01, true, b"abcdef");
        let whole = std::mem::take(&mut buf);
        // feed byte by byte: nothing parses until the frame is complete
        for i in 0..whole.len() - 1 {
            assert!(
                parse_frame(&whole[..=i]).unwrap().is_none(),
                "frame completo con {} byte",
                i + 1
            );
        }
        let (f, used) = parse_frame(&whole).unwrap().expect("frame completo");
        assert_eq!(f.payload, b"abcdef");
        assert_eq!(used, whole.len());
    }

    fn frame(opcode: u8, fin: bool, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(if fin { 0x80 } else { 0 } | opcode);
        let len = payload.len();
        if len < 126 {
            out.push(len as u8);
        } else if len < 65_536 {
            out.push(126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
        out.extend_from_slice(payload);
        out
    }
}

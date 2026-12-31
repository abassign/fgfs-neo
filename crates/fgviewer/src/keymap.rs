//! # Mechanism: keyboard mapping of the viewer window (letters, pan keys)
//!
//! `letter_key` turns a winit key press into its letter **including the control
//! codes CTRL produces** (`CTRL+V` arrives as `Character("\u{16}")`, not `"v"`,
//! so a plain `eq_ignore_ascii_case("v")` never matched, C122).
//!
//! `pan_axis` maps CTRL+SHIFT+arrows/pages to FG's viewpoint offsets
//! (`/sim/current-view/{x,y,z}-offset-m`): left/right = x, Up/Down = z (towards
//! the aircraft is less z), PageUp/PageDown = y. Alt multiplies the step in the
//! caller.
//!
//! Contract: pure functions on winit key types; no window state.

/// The letter of a key press, **including** the control codes CTRL produces:
/// `CTRL+V` arrives as `Character("\u{16}")`, not as `"v"`, so a plain
/// `eq_ignore_ascii_case("v")` never matches and FG's CTRL+V did nothing (C122).
pub fn letter_key(key: &winit::keyboard::Key) -> Option<char> {
    let winit::keyboard::Key::Character(text) = key else {
        return None;
    };
    let mut chars = text.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match c {
        'a'..='z' | 'A'..='Z' => Some(c.to_ascii_lowercase()),
        // 0x01..=0x1a is CTRL+A..CTRL+Z.
        '\u{1}'..='\u{1a}' => char::from_u32(u32::from(c) + 0x60),
        _ => None,
    }
}

/// Step of one CTRL+SHIFT+arrow press, metres (Alt multiplies it).
pub const VIEW_PAN_STEP: f32 = 0.1;

/// Which axis a CTRL+SHIFT key moves, in FG's viewpoint frame: `0` = x (right),
/// `1` = y (up), `2` = z (**back**), with the sign of the step.
///
/// The arrows are the two axes a person walks: left/right and forward/back —
/// `Up` brings the viewpoint **towards** the aircraft, `Down` away from it. The
/// vertical axis is on the page keys (`PageUp` up, `PageDown` down).
pub fn pan_axis(key: &winit::keyboard::Key) -> Option<(usize, f32)> {
    use winit::keyboard::{Key, NamedKey};
    let Key::Named(named) = key else {
        return None;
    };
    Some(match named {
        NamedKey::ArrowRight => (0, 1.0),
        NamedKey::ArrowLeft => (0, -1.0),
        // x right / y up / z back: towards the aircraft means *less* z.
        NamedKey::ArrowUp => (2, -1.0),
        NamedKey::ArrowDown => (2, 1.0),
        NamedKey::PageUp => (1, 1.0),
        NamedKey::PageDown => (1, -1.0),
        _ => return None,
    })
}

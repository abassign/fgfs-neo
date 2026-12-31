//! # Mechanism: FG's HUD `<tape>` and `<gauge>` — a moving scale
//!
//! Both are FG's "instrument scale" (`$FG_ROOT/Docs/README.hud` §2.2.2/§2.2.4):
//! a box in the 640x480 HUD plane whose **numbers scroll** past a fixed pointer.
//! `<tape>` is the strip at the edge of the HUD (`Huds/Sets/parameters.xml`: KIAS,
//! AMSL, VS), `<gauge>` the same axis with `<option>notext</option>`
//! (`Huds/Sets/controls.xml`: elevator, aileron, rudder, trim); the difference in
//! FG is the default orientation, and this module treats them as one mechanism.
//!
//! Geometry, all in the plane's own pixels:
//!
//! ```text
//! p = centre + (value_at_tick - value) * length / display-span
//! ```
//!
//! so a `display-span` of 50 kt over a 200 px high tape is 4 px per knot and the
//! numbers grow **upwards** (§2.1: "positive <y> in the upper half").
//!
//! Contract:
//! * `<input>` through [`Input`] (factor/offset/min/max/damp), `<condition>`
//!   hides the whole instrument;
//! * ticks at `<minor-divisions>` steps, numbers at `<major-divisions>` steps,
//!   both clipped to the visible span; `<option>noticks</option>` and
//!   `<option>notext</option>` are honoured;
//! * `pointer-type` `fixed` draws the marker at the middle of the box (that is
//!   what makes a tape a tape), `moving` draws it at the value's position;
//!   `marker-offset` moves it along the axis;
//! * the box edges named by `tick-*` get tick marks and the ones named by
//!   `cap-*` get a border line; the numbers go on the `<option>` side
//!   (`left`/`right`/`top`/`bottom`/`both`), `right` (vertical) or `top`
//!   (horizontal) when the data says nothing.
//!
//! **Declared approximations** (not FG-identical, and the reason is that the HUD
//! source is not in this FlightGear tree, only `README.hud` describes it):
//! * FG's exact `tick-*`/`cap-*` semantics are not reproduced — here each flag
//!   means "this edge of the box", which draws a readable instrument and uses
//!   every flag the data sets;
//! * `tick-type circle`, `tick-length constant|variable`, `zoom`, `modulo`,
//!   `autoticks` are accepted and ignored (a major tick is longer than a minor
//!   one, which is what the data asks for);
//! * `<gauge>` items of FG's own data (`Huds/Sets/controls.xml`) declare
//!   `major-divisions 50` with an input range of 2 units and **no**
//!   `display-span`: read as value steps (the one rule above) no tick falls
//!   inside the range, so such a gauge draws its pointer only. Whether FG means
//!   "50 divisions across the box" there is undecidable from `README.hud`, and
//!   the HUD source (`src/HUD/xmlhud.cxx`) is **not** in the FlightGear tree
//!   this project reads from. Declared, not guessed.
//!
//! FG reference: `$FG_ROOT/Docs/README.hud` §2.1.3, §2.2.2, §2.2.4;
//! `$FG_ROOT/Huds/Sets/{parameters,controls}.xml`, `$FG_ROOT/Huds/f16.xml`.
//! Verified by: `a_vertical_tape_puts_the_value_at_the_centre`,
//! `ticks_and_numbers_follow_the_display_span`, `a_fixed_pointer_stays_centred`.

use fg_props::PropValue;
use fg_render::hud::{Align, Hud, font};

use super::input::Input;
use super::{Cond, child, text_of};

/// Which way the scale runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Vertical,
    Horizontal,
}

/// Which side of the box carries the numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Side {
    Left,
    Top,
    #[default]
    Right,
    Bottom,
    Both,
}

/// FG's `pointer-type`: `fixed` = the marker stays, the numbers scroll.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Pointer {
    #[default]
    Fixed,
    Moving,
}

/// One `<tape>`/`<gauge>`.
#[derive(Clone, Debug, PartialEq)]
pub struct Scale {
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub orientation: Orientation,
    /// Value range visible across the axis (FG's `display-span`).
    pub display_span: f64,
    pub major: f64,
    pub minor: f64,
    pub notext: bool,
    pub noticks: bool,
    pub number_side: Side,
    pub pointer: Option<Pointer>,
    pub marker_offset: f32,
    pub tick_sides: [bool; 4],
    pub cap_sides: [bool; 4],
    pub input: Input,
    pub condition: Option<Cond>,
}

impl Scale {
    pub fn parse(node: &roxmltree::Node<'_, '_>, offset: [f32; 2]) -> Self {
        let num = |name: &str| {
            child(node, name)
                .map(|n| text_of(&n).parse::<f32>().unwrap_or(0.0))
                .unwrap_or(0.0)
        };
        let flag = |name: &str| {
            child(node, name)
                .map(|n| text_of(&n) == "true")
                .unwrap_or(false)
        };
        let mut orientation = Orientation::Vertical;
        let mut number_side = Side::default();
        let mut notext = false;
        let mut noticks = false;
        for option in node
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "option")
        {
            match text_of(&option).to_ascii_lowercase().as_str() {
                "horizontal" => orientation = Orientation::Horizontal,
                "vertical" => orientation = Orientation::Vertical,
                "left" => number_side = Side::Left,
                "right" => number_side = Side::Right,
                "top" => number_side = Side::Top,
                "bottom" => number_side = Side::Bottom,
                "both" => number_side = Side::Both,
                "notext" => notext = true,
                "noticks" => noticks = true,
                _ => {}
            }
        }
        let span_raw = f64::from(num("display-span"));
        let major_raw = f64::from(num("major-divisions"));
        let minor_raw = f64::from(num("minor-divisions"));
        let input = Input::parse(child(node, "input").as_ref());
        // One rule for both families: `<major-divisions>`/`<minor-divisions>` are
        // **value steps**, and `display-span` is how much of the scale fits in the
        // box (KIAS: 10 kt majors, 5 kt minors over 50 kt). Without a span the
        // box shows one unit, which is the data's own default.
        let span = if span_raw > 0.0 { span_raw } else { 1.0 };
        let major = if major_raw > 0.0 { major_raw } else { span };
        let minor = if minor_raw > 0.0 { minor_raw } else { major };
        Self {
            name: child(node, "name").map(|n| text_of(&n)).unwrap_or_default(),
            x: num("x") + offset[0],
            y: num("y") + offset[1],
            w: num("width"),
            h: num("height"),
            orientation,
            display_span: span,
            major,
            minor,
            notext,
            noticks,
            number_side,
            pointer: match child(node, "pointer-type").map(|n| text_of(&n)) {
                Some(t) if t == "moving" => Some(Pointer::Moving),
                Some(t) if t == "fixed" => Some(Pointer::Fixed),
                _ if flag("enable-pointer") => Some(Pointer::Fixed),
                _ => None,
            },
            marker_offset: num("marker-offset"),
            tick_sides: [
                flag("tick-left"),
                flag("tick-right"),
                flag("tick-bottom"),
                flag("tick-top"),
            ],
            cap_sides: [
                flag("cap-left"),
                flag("cap-right"),
                flag("cap-bottom"),
                flag("cap-top"),
            ],
            input,
            condition: child(node, "condition").and_then(|c| Cond::parse(&c)),
        }
    }

    /// Pixels per unit of value along the axis.
    pub fn pixels_per_unit(&self) -> f64 {
        let length = f64::from(self.length());
        length / self.display_span
    }

    fn length(&self) -> f32 {
        match self.orientation {
            Orientation::Vertical => self.h.abs(),
            Orientation::Horizontal => self.w.abs(),
        }
    }

    /// Where a value sits along the axis, in plane coordinates: the middle of the
    /// box is the current value, higher values up (vertical) or right
    /// (horizontal).
    fn position(&self, value: f64, at: f64) -> f32 {
        let d = (at - value) * self.pixels_per_unit();
        match self.orientation {
            Orientation::Vertical => self.y + self.h * 0.5 + d as f32,
            Orientation::Horizontal => self.x + self.w * 0.5 + d as f32,
        }
    }

    /// Draw the scale with `value`, in FG's plane coordinates.
    pub fn draw(&self, value: f64, color: [f32; 4], out: &mut Hud) {
        let vertical = self.orientation == Orientation::Vertical;
        let x0 = self.x.min(self.x + self.w);
        let y0 = self.y.min(self.y + self.h);
        let w = self.w.abs();
        let h = self.h.abs();
        let (x1, y1) = (x0 + w, y0 + h);
        // Border lines on the edges the data calls `cap-*`.
        if self.cap_sides[0] {
            out.rect(x0, y0, 1.0, h, color);
        }
        if self.cap_sides[1] {
            out.rect(x1 - 1.0, y0, 1.0, h, color);
        }
        if self.cap_sides[2] {
            out.rect(x0, y0, w, 1.0, color);
        }
        if self.cap_sides[3] {
            out.rect(x0, y1 - 1.0, w, 1.0, color);
        }
        if !self.noticks {
            let half = self.display_span * 0.5;
            let first = ((value - half) / self.minor).ceil() * self.minor;
            let count = ((2.0 * half / self.minor).floor() as usize + 2).min(400);
            for i in 0..count {
                let at = first + self.minor * i as f64;
                if at > value + half + 1e-9 {
                    break;
                }
                let is_major = (at / self.major - (at / self.major).round()).abs() < 1e-6;
                let p = self.position(value, at);
                let long = if vertical { w } else { h };
                let len = if is_major { long * 0.55 } else { long * 0.3 };
                for (side, on) in self.tick_sides.iter().enumerate() {
                    if !*on {
                        continue;
                    }
                    // A vertical scale has left/right edges, a horizontal one
                    // bottom/top: the other two flags do not apply.
                    match (vertical, side) {
                        (true, 0) => out.rect(x0, p - 0.5, len, 1.0, color),
                        (true, 1) => out.rect(x1 - len, p - 0.5, len, 1.0, color),
                        (false, 2) => out.rect(p - 0.5, y0, 1.0, len, color),
                        (false, 3) => out.rect(p - 0.5, y1 - len, 1.0, len, color),
                        _ => {}
                    }
                }
                if is_major && !self.notext {
                    let text = format_number(at);
                    let sides: [Side; 2] = match (vertical, self.number_side) {
                        (true, Side::Left) => [Side::Left, Side::Left],
                        (true, Side::Both) => [Side::Left, Side::Right],
                        (true, _) => [Side::Right, Side::Right],
                        (false, Side::Bottom) => [Side::Bottom, Side::Bottom],
                        (false, Side::Both) => [Side::Bottom, Side::Top],
                        (false, _) => [Side::Top, Side::Top],
                    };
                    self.number(sides[0], p, &text, color, out);
                    if self.number_side == Side::Both {
                        self.number(sides[1], p, &text, color, out);
                    }
                }
            }
        }
        // The pointer: `fixed` stays in the middle while the numbers scroll.
        if let Some(pointer) = self.pointer {
            let at = match pointer {
                Pointer::Fixed => value - f64::from(self.marker_offset) / self.pixels_per_unit(),
                Pointer::Moving => value,
            };
            let p = self.position(value, at);
            if vertical {
                out.rect(x0, p - 1.0, w, 2.0, color);
            } else {
                out.rect(p - 1.0, y0, 2.0, h, color);
            }
        }
    }

    /// One number of the scale, on `side`, vertically centred on the tick at `p`.
    fn number(&self, side: Side, p: f32, text: &str, color: [f32; 4], out: &mut Hud) {
        let dim = font::GLYPH_H as f32;
        let x0 = self.x.min(self.x + self.w);
        let y0 = self.y.min(self.y + self.h);
        let (x1, y1) = (x0 + self.w.abs(), y0 + self.h.abs());
        match side {
            Side::Left => out.text(x0 + 1.0, p - dim * 0.5, Align::Left, color, text),
            Side::Right => out.text(x1 - 1.0, p - dim * 0.5, Align::Right, color, text),
            Side::Bottom => out.text(p, y0 + 1.0, Align::Center, color, text),
            Side::Top => out.text(p, y1 - 1.0 - dim, Align::Center, color, text),
            Side::Both => {}
        }
    }
}

/// A tick's number: whole numbers when the step is a whole number, one decimal
/// when it is not (FG prints the divisions' own value).
fn format_number(value: f64) -> String {
    if (value - value.round()).abs() < 1e-6 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.1}")
    }
}

/// The value of a scale's channel, if it has one.
pub fn channel_value(input: &Input, tree: &fg_props::Tree, state: &mut f64) -> Option<f64> {
    match input.value(tree, state)? {
        PropValue::Float(f) => Some(f),
        other => Some(other.as_f64()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scale(xml: &str, tag: &str) -> Scale {
        let text = format!("<{tag}>{xml}</{tag}>");
        let doc = roxmltree::Document::parse(&text).unwrap();
        Scale::parse(&doc.root_element(), [0.0, 0.0])
    }

    /// KIAS of `Huds/Sets/parameters.xml`: 28x200 at x -280, span 50, 10/5.
    fn kias() -> Scale {
        scale(
            "<name>KIAS</name><x>-280</x><y>-100</y><width>28</width><height>200</height>\
             <option>right</option><option>vertical</option>\
             <major-divisions>10</major-divisions><minor-divisions>5</minor-divisions>\
             <display-span>50.0</display-span>\
             <tick-left>true</tick-left><cap-left>true</cap-left>\
             <enable-pointer>true</enable-pointer><pointer-type>fixed</pointer-type>\
             <input><property>/velocities/airspeed-kt</property><min>0.0</min></input>",
            "tape",
        )
    }

    #[test]
    fn a_vertical_tape_puts_the_value_at_the_centre() {
        let t = kias();
        assert_eq!(t.orientation, Orientation::Vertical);
        assert_eq!(t.number_side, Side::Right);
        // 200 px over 50 kt = 4 px per knot, and the value is in the middle.
        assert!((t.pixels_per_unit() - 4.0).abs() < 1e-9);
        let middle = t.y + t.h * 0.5;
        assert!((t.position(120.0, 120.0) - middle).abs() < 1e-6);
        // 10 kt more is 40 px higher, 10 kt less is 40 px lower.
        assert!((t.position(120.0, 130.0) - (middle + 40.0)).abs() < 1e-6);
        assert!((t.position(120.0, 110.0) - (middle - 40.0)).abs() < 1e-6);
    }

    #[test]
    fn ticks_and_numbers_follow_the_display_span() {
        let t = kias();
        let mut hud = Hud::default();
        t.draw(120.0, [0.0, 1.0, 0.0, 1.0], &mut hud);
        let glyphs = hud
            .quads()
            .iter()
            .filter(|q| q.w == fg_render::hud::font::GLYPH_W as f32)
            .count();
        let rects = hud.quads().len() - glyphs;
        // 95..145 every 5 kt -> 11 ticks, plus the left border and the pointer.
        assert_eq!(rects, 13, "ticks + cap + pointer");
        // 100 110 120 130 140 -> five three-digit numbers.
        assert_eq!(glyphs, 15, "numbers of the major ticks");
        // Nothing is drawn outside the box.
        for q in hud.quads() {
            assert!(q.y >= t.y - fg_render::hud::font::GLYPH_H as f32 && q.y <= t.y + t.h);
        }
    }

    #[test]
    fn a_fixed_pointer_stays_centred_while_the_numbers_move() {
        let t = kias();
        let middle = t.y + t.h * 0.5;
        let pointer = |v: f64| {
            let mut hud = Hud::default();
            t.draw(v, [0.0; 4], &mut hud);
            // The pointer is the last quad: a 2 px bar across the box.
            *hud.quads().last().unwrap()
        };
        let a = pointer(80.0);
        assert!(a.h <= 2.0, "pointer is the flat bar");
        assert!((a.y + 1.0 - middle).abs() < 1e-6, "fixed: {:?}", a);
        let b = pointer(200.0);
        assert!((b.y - a.y).abs() < 1e-6, "the pointer does not move");
    }

    #[test]
    fn notext_and_noticks_are_honoured() {
        let t = scale(
            "<x>0</x><y>0</y><width>10</width><height>100</height>\
             <major-divisions>10</major-divisions><minor-divisions>5</minor-divisions>\
             <display-span>50</display-span><option>noticks</option><option>notext</option>\
             <input><property>/sim/x</property></input>",
            "gauge",
        );
        let mut hud = Hud::default();
        t.draw(10.0, [0.0; 4], &mut hud);
        assert!(hud.is_empty(), "nothing drawn: {}", hud.quads().len());
    }
}

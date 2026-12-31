//! # Mechanism: FG's HUD `<ladder>` — the pitch ladder
//!
//! `$FG_ROOT/Huds/Instruments/ladder.xml` (the G91's `default.xml` imports it):
//! rungs every `<divisions>` degrees of pitch, `compression-factor` pixels per
//! degree, rotated with the bank angle, with a hole in the middle
//! (`<screen-hole>`) so the centre of the HUD stays readable. Doc:
//! `$FG_ROOT/Docs/README.hud` §2.2.6, `Docs/README.xmlhud` (the older, more
//! explicit description of the same geometry).
//!
//! Contract:
//! * the ladder turns about the **centre of its box** `<x>/<y>/<width>/<height>`
//!   (the data puts that box on the HUD plane's centre: `-60,-90,120,180`);
//! * a rung at pitch angle `a` sits `(pitch - a) * compression-factor` pixels from
//!   that centre and is rotated by `+roll` (in a right bank the horizon's right
//!   end rises, which is how the world turns on the glass);
//! * rungs whose offset falls outside the box are not drawn; rungs come from
//!   `-display-span/2 … +display-span/2` in steps of `divisions`;
//! * each rung is two bars split by `<screen-hole>`, and carries its angle at the
//!   inner ends;
//! * `<enable-fuselage-ref-line>` (the waterline at the centre),
//!   `<enable-target-spot>` (the boresight box) and `<enable-zenith>` /
//!   `<enable-nadir>` (the vertical reference) are drawn;
//! * **declared, not guessed**: every other `enable-*` of the file
//!   (`velocity-vector`, `drift-marker`, `alpha-bracket`, `energy-marker`,
//!   `climb-dive-marker`, `glide-slope-marker`, `energy-worm`,
//!   `waypoint-marker`, `hat`) needs data this port does not compute yet and is
//!   counted in the loader's "not drawn" list; `<type>climb-dive</type>` is
//!   drawn as `<type>pitch</type>` (FG's flight-path ladder needs the alpha
//!   channel, which the data here never enables);
//! * numbers are not rotated with the rung (they stay upright, which is what a
//!   pilot reads on the glass).
//!
//! FG reference: `$FG_ROOT/Huds/Instruments/ladder.xml`, `Huds/f16.xml`,
//! `Docs/README.hud` §2.2.6.
//! Verified by: `a_rung_sits_where_pitch_and_compression_say`,
//! `roll_rotates_the_rung_about_the_box_centre`, `the_screen_hole_splits_the_rung`,
//! `rungs_outside_the_box_are_not_drawn`.

use fg_render::hud::{Align, Hud, font};

use super::input::Input;
use super::{Cond, child, text_of};

/// The `enable-*` options this port does not draw (declared by the loader).
pub const UNDRAWN: &[&str] = &[
    "enable-velocity-vector",
    "enable-drift-marker",
    "enable-alpha-bracket",
    "enable-energy-marker",
    "enable-climb-dive-marker",
    "enable-glide-slope-marker",
    "enable-energy-worm",
    "enable-waypoint-marker",
    "enable-hat",
];

/// One `<ladder>`.
#[derive(Clone, Debug, PartialEq)]
pub struct Ladder {
    pub name: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub pitch: Input,
    pub roll: Input,
    /// Pixels per degree (FG's `compression-factor`).
    pub compression: f32,
    /// Total pitch range of the ladder, degrees.
    pub display_span: f32,
    /// Degrees between rungs.
    pub divisions: f32,
    /// Width of the gap in the middle of a rung, pixels.
    pub screen_hole: f32,
    pub fuselage_ref: bool,
    pub target_spot: bool,
    pub zenith: bool,
    pub nadir: bool,
    /// The `enable-*` options this item asks for and this port does not draw.
    pub undrawn: Vec<&'static str>,
    pub condition: Option<Cond>,
}

impl Ladder {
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
        let undrawn: Vec<&'static str> =
            UNDRAWN.iter().copied().filter(|name| flag(name)).collect();
        let compression = num("compression-factor");
        let divisions = num("divisions");
        let span = num("display-span");
        Self {
            name: child(node, "name").map(|n| text_of(&n)).unwrap_or_default(),
            x: num("x") + offset[0],
            y: num("y") + offset[1],
            w: num("width"),
            h: num("height"),
            pitch: Input::parse(child(node, "pitch-input").as_ref()),
            roll: Input::parse(child(node, "roll-input").as_ref()),
            compression: if compression > 0.0 { compression } else { 10.0 },
            display_span: if span > 0.0 { span } else { 30.0 },
            divisions: if divisions > 0.0 { divisions } else { 5.0 },
            screen_hole: num("screen-hole").max(0.0),
            fuselage_ref: flag("enable-fuselage-ref-line"),
            target_spot: flag("enable-target-spot"),
            zenith: flag("enable-zenith"),
            nadir: flag("enable-nadir"),
            undrawn,
            condition: child(node, "condition").and_then(|c| Cond::parse(&c)),
        }
    }

    /// Centre of the box (the ladder's pivot).
    pub fn centre(&self) -> [f32; 2] {
        [self.x + self.w * 0.5, self.y + self.h * 0.5]
    }

    /// A point of the ladder: `along` pixels right of the pivot, `down` pixels
    /// from the rung's offset (already `(pitch - angle) * compression`), rotated
    /// by `+roll` about the pivot: in a right bank the horizon's right end rises,
    /// which is how the world turns on the glass.
    pub fn point(&self, along: f32, down: f32, roll: f32) -> [f32; 2] {
        let (sin, cos) = roll.to_radians().sin_cos();
        let [cx, cy] = self.centre();
        [cx + along * cos - down * sin, cy + along * sin + down * cos]
    }

    /// Draw the ladder for the given pitch and roll, degrees.
    pub fn draw(&self, pitch: f32, roll: f32, color: [f32; 4], out: &mut Hud) {
        let half_span = self.display_span * 0.5;
        let rungs = (half_span / self.divisions).floor() as i32;
        let half_bar = self.w * 0.5 - 1.0;
        let gap = self.screen_hole * 0.5;
        let dim = font::GLYPH_H as f32;
        for k in -rungs..=rungs {
            let angle = k as f32 * self.divisions;
            let down = (pitch - angle) * self.compression;
            if down.abs() > self.h * 0.5 {
                continue;
            }
            for side in [-1.0_f32, 1.0] {
                let a = self.point(side * gap, down, roll);
                let b = self.point(side * half_bar, down, roll);
                out.line(a, b, 1.0, color);
            }
            if k == 0 {
                continue;
            }
            let text = format!("{}", angle.round() as i32);
            for (side, align) in [(-1.0_f32, Align::Right), (1.0, Align::Left)] {
                let p = self.point(side * (gap + 2.0), down, roll);
                out.text(p[0], p[1] - dim * 0.5, align, color, &text);
            }
        }
        // The aircraft's own references.
        if self.fuselage_ref {
            let a = self.point(-self.w * 0.35, 0.0, roll);
            let b = self.point(self.w * 0.35, 0.0, roll);
            out.line(a, b, 2.0, color);
        }
        if self.target_spot {
            // FG draws the boresight as a small circle; a 7 px box is the same
            // aiming point without an arc rasteriser (declared approximation).
            let r = 3.5;
            for (dx, dy) in [(-r, -r), (r, -r), (r, r), (-r, r)] {
                let a = self.point(dx, dy, roll);
                let b = if dx.abs() > 0.0 && dy.abs() > 0.0 {
                    self.point(-dx, dy, roll)
                } else {
                    self.point(dx, -dy, roll)
                };
                out.line(a, b, 1.0, color);
            }
        }
        for on in [self.zenith, self.nadir] {
            if !on {
                continue;
            }
            // A short vertical reference at the top (or bottom) of the box.
            let sign = if on == self.zenith { 1.0 } else { -1.0 };
            let a = self.point(0.0, sign * self.h * 0.5, roll);
            let b = self.point(0.0, sign * (self.h * 0.5 - self.h * 0.15), roll);
            out.line(a, b, 1.0, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Huds/Instruments/ladder.xml` of the installed fgdata.
    fn ladder() -> Ladder {
        let text = r#"<ladder>
            <name>Pitch Ladder</name><type>pitch</type>
            <x>-60</x><y>-90</y><width>120</width><height>180</height>
            <roll-input><property>/orientation/roll-deg</property></roll-input>
            <pitch-input><property>/orientation/pitch-deg</property></pitch-input>
            <compression-factor>11.0</compression-factor>
            <display-span>45.0</display-span>
            <divisions>10.0</divisions>
            <screen-hole>50</screen-hole>
            <enable-fuselage-ref-line>false</enable-fuselage-ref-line>
            <enable-target-spot>true</enable-target-spot>
            <enable-zenith>true</enable-zenith>
            <enable-nadir>true</enable-nadir>
            <enable-velocity-vector>false</enable-velocity-vector>
        </ladder>"#;
        let doc = roxmltree::Document::parse(text).unwrap();
        Ladder::parse(&doc.root_element(), [0.0, 0.0])
    }

    /// All the corner coordinates of the free quads (the ladder's lines).
    fn corners(hud: &Hud) -> Vec<[f32; 2]> {
        hud.quads()
            .iter()
            .filter_map(|q| q.corners)
            .flatten()
            .collect()
    }

    #[test]
    fn a_rung_sits_where_pitch_and_compression_say() {
        let l = ladder();
        // Pivot is the box centre: (-60+60, -90+90) = (0, 0).
        assert_eq!(l.centre(), [0.0, 0.0]);
        // Pitch 5, no roll: the 0 degree rung is 5*11 = 55 px below the centre,
        // the 10 degree rung 55 px above, the -10 rung 165 px below (outside the
        // 180 px box: not drawn).
        let mut hud = Hud::default();
        l.draw(5.0, 0.0, [0.0; 4], &mut hud);
        let ys: Vec<f32> = corners(&hud).iter().map(|p| p[1]).collect();
        assert!(ys.iter().any(|y| (*y + 55.0).abs() < 1.0), "{ys:?}");
        assert!(ys.iter().any(|y| (*y - 55.0).abs() < 1.0), "{ys:?}");
        assert!(!ys.iter().any(|y| (*y + 165.0).abs() < 1.0), "{ys:?}");
    }

    #[test]
    fn roll_rotates_the_rung_about_the_box_centre() {
        let l = ladder();
        // 90 degrees of bank: a point 60 px right of the pivot lands 60 px above.
        let p = l.point(60.0, 0.0, 90.0);
        assert!((p[0]).abs() < 1e-3, "{p:?}");
        assert!((p[1] - 60.0).abs() < 1e-3, "{p:?}");
        // 30 degrees: the same point moves up-left.
        let p = l.point(60.0, 0.0, 30.0);
        assert!(p[0] < 60.0 && p[1] > 0.0, "{p:?}");
    }

    #[test]
    fn the_screen_hole_splits_the_rung() {
        let l = ladder();
        let mut hud = Hud::default();
        l.draw(0.0, 0.0, [0.0; 4], &mut hud);
        // The 0 degree rung is two bars on the centre line (|y| <= 0.5 px, the
        // thickness): from 25 to 59 px on each side of the hole.
        let bars: Vec<[f32; 2]> = corners(&hud)
            .into_iter()
            .filter(|p| p[1].abs() < 0.51)
            .collect();
        let xs: Vec<f32> = bars.iter().map(|p| p[0]).collect();
        assert!(xs.iter().any(|x| (*x - 25.0).abs() < 0.01), "{xs:?}");
        assert!(xs.iter().any(|x| (*x + 25.0).abs() < 0.01), "{xs:?}");
        assert!(xs.iter().any(|x| (*x - 59.0).abs() < 0.01), "{xs:?}");
        assert!(xs.iter().any(|x| (*x + 59.0).abs() < 0.01), "{xs:?}");
    }

    #[test]
    fn rungs_outside_the_box_are_not_drawn() {
        let l = ladder();
        // Pitch 40: every rung of the visible span is far outside the box.
        let mut hud = Hud::default();
        l.draw(40.0, 0.0, [0.0; 4], &mut hud);
        // Only the aircraft references are left: the target-spot box (4 lines)
        // and the zenith/nadir marks (1 each). No rung.
        let lines = hud.quads().iter().filter(|q| q.corners.is_some()).count();
        assert_eq!(lines, 6, "references only");
    }

    #[test]
    fn the_undrawn_options_are_named() {
        let l = ladder();
        assert!(l.undrawn.is_empty(), "{:?}", l.undrawn);
        let text = "<ladder><enable-velocity-vector>true</enable-velocity-vector>\
                    <enable-hat>true</enable-hat></ladder>";
        let doc = roxmltree::Document::parse(text).unwrap();
        let l = Ladder::parse(&doc.root_element(), [0.0, 0.0]);
        assert_eq!(l.undrawn, vec!["enable-velocity-vector", "enable-hat"]);
    }
}

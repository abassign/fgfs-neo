//! Approach lighting systems and helipad perimeter lights (C233).
//!
//! Approach code -> system table from the X-Plane `apt.dat` 1000 specification
//! (row 100 fields 14/23, values 0..12): ODALS, MALSR, SSALR, ALSF-1, ALSF-2,
//! Calvert, Calvert Cat II/III, SSALF, SALS, SALSF, MALS, SSALS.
//! Geometry is a 3D pole fixture per lamp; the outermost five lamps of the
//! systems that have sequenced flashers keep their own mesh so the flash can
//! run toward the threshold. ALSF-2 and Calvert Cat II/III add the red side
//! rows in the last 300 m.

use fg_navdata::Helipad;
use fg_scene::geo::direct_geod;

use super::{Builder, LampColor, LightClass};

pub(super) struct ApproachSpec {
    /// Distance of the first lamp from the threshold, metres.
    pub(super) start_m: f64,
    pub(super) length_m: f64,
    pub(super) step_m: f64,
    pub(super) crossbars: &'static [f64],
    pub(super) red_side: bool,
    pub(super) flashers: bool,
}

pub(super) fn spec(code: u8) -> Option<ApproachSpec> {
    // Layout sizes from ICAO Annex 14 / FAA: ODALS five lamps 300 ft (91 m)
    // apart from 1000 ft; MALR/MALS 2400 ft; SSALR/SSALF/SALS/SALSF/SSALS
    // 1400 ft with one 300 m crossbar; ALSF-1/2 2400 ft; Calvert 900 m.
    let s = match code {
        1 => ApproachSpec {
            start_m: 305.0,
            length_m: 669.0,
            step_m: 91.0,
            crossbars: &[],
            red_side: false,
            flashers: false,
        },
        2 => ApproachSpec {
            start_m: 30.0,
            length_m: 730.0,
            step_m: 30.0,
            crossbars: &[300.0, 450.0, 600.0, 730.0],
            red_side: false,
            flashers: true,
        },
        3 => ApproachSpec {
            start_m: 30.0,
            length_m: 420.0,
            step_m: 30.0,
            crossbars: &[300.0],
            red_side: false,
            flashers: true,
        },
        4 | 5 => ApproachSpec {
            start_m: 30.0,
            length_m: 730.0,
            step_m: 30.0,
            crossbars: &[150.0, 300.0, 450.0, 600.0, 730.0],
            red_side: code == 5,
            flashers: true,
        },
        6 | 7 => ApproachSpec {
            start_m: 30.0,
            length_m: 900.0,
            step_m: 30.0,
            crossbars: &[300.0, 600.0, 900.0],
            red_side: code == 7,
            flashers: code == 7,
        },
        8 | 10 => ApproachSpec {
            start_m: 30.0,
            length_m: 420.0,
            step_m: 30.0,
            crossbars: &[300.0],
            red_side: false,
            flashers: true,
        },
        9 | 12 => ApproachSpec {
            start_m: 30.0,
            length_m: 420.0,
            step_m: 30.0,
            crossbars: &[300.0],
            red_side: false,
            flashers: false,
        },
        11 => ApproachSpec {
            start_m: 30.0,
            length_m: 730.0,
            step_m: 30.0,
            crossbars: &[300.0, 450.0, 600.0, 730.0],
            red_side: false,
            flashers: false,
        },
        _ => return None,
    };
    Some(s)
}
/// Add the approach lighting system of one runway end. The threshold is at
/// `threshold_s` along the physical runway from `(lat0, lon0)` heading `hdg`;
/// `end_hdg` is the landing direction of this end.
#[allow(clippy::too_many_arguments)]
pub(super) fn add_approach_end(
    b: &mut Builder<'_>,
    lat0: f64,
    lon0: f64,
    hdg: f64,
    threshold_s: f64,
    end_hdg: f64,
    code: u8,
) {
    let Some(sp) = spec(code) else {
        return;
    };
    let (tlat, tlon) = direct_geod(lat0, lon0, hdg, threshold_s);
    let outward = end_hdg + 180.0;
    let ground = b.ground;
    let fallback = b.fallback_elev;
    let center = move |d: f64| -> (f64, f64, f64) {
        let (clat, clon) = direct_geod(tlat, tlon, outward, d);
        let h = ground(clat, clon).unwrap_or(fallback);
        (clat, clon, h)
    };
    let lateral = move |clat: f64, clon: f64, off: f64| -> (f64, f64) {
        direct_geod(clat, clon, end_hdg + 90.0, off)
    };

    // Centerline row of white lamps.
    let mut d = sp.start_m;
    while d <= sp.length_m + 0.01 {
        let (clat, clon, h) = center(d);
        b.pole_lamp(
            clat,
            clon,
            h,
            end_hdg,
            LampColor::White,
            LightClass::Approach,
            false,
        );
        b.stats.approach += 1;
        d += sp.step_m;
    }
    // Crossbars (5 lamps each, 4.5 m spacing).
    for &cd in sp.crossbars {
        if cd > sp.length_m + 1.0 {
            continue;
        }
        let (clat, clon, h) = center(cd);
        for off in [-9.0, -4.5, 0.0, 4.5, 9.0] {
            let (lat, lon) = lateral(clat, clon, off);
            b.pole_lamp(
                lat,
                lon,
                h,
                end_hdg,
                LampColor::White,
                LightClass::Approach,
                false,
            );
            b.stats.approach += 1;
        }
    }
    // ALSF-2 / Calvert Cat II/III red side rows in the first 300 m.
    if sp.red_side {
        let mut d = 30.0;
        while d <= 300.01 {
            let (clat, clon, h) = center(d);
            for off in [-6.0, 6.0] {
                let (lat, lon) = lateral(clat, clon, off);
                b.inset_lamp(
                    lat,
                    lon,
                    h + 0.02,
                    end_hdg,
                    LampColor::Red,
                    LightClass::Approach,
                );
                b.stats.approach += 1;
            }
            d += 30.0;
        }
    }
    // Sequenced flashers: five lamps from the outer end toward the threshold.
    if sp.flashers {
        for k in 0..5 {
            let d = (sp.length_m * (1.0 - k as f64 * 0.2)).max(sp.step_m);
            let (clat, clon, h) = center(d);
            b.flasher(clat, clon, h, end_hdg, k);
        }
    }
}

/// Green perimeter lights of a helipad (`apt.dat` row 102, edge lights on).
pub(super) fn add_helipad(b: &mut Builder<'_>, hp: &Helipad) {
    if hp.edge_lights == 0 || hp.length_m <= 0.0 || hp.width_m <= 0.0 {
        return;
    }
    let half_l = hp.length_m * 0.5;
    let half_w = hp.width_m * 0.5;
    let perimeter = 2.0 * (hp.length_m + hp.width_m);
    let n = (perimeter / 3.0).ceil().max(4.0) as usize;
    for i in 0..n {
        let mut s = i as f64 * perimeter / n as f64;
        let (along, side) = if s < hp.length_m {
            (-half_l + s, -half_w)
        } else {
            s -= hp.length_m;
            if s < hp.width_m {
                (half_l, -half_w + s)
            } else {
                s -= hp.width_m;
                if s < hp.length_m {
                    (half_l - s, half_w)
                } else {
                    s -= hp.length_m;
                    (-half_l, half_w - s)
                }
            }
        };
        let (clat, clon) = direct_geod(hp.lat, hp.lon, hp.heading_deg, along);
        let (lat, lon) = direct_geod(clat, clon, hp.heading_deg + 90.0, side);
        let h = b.height(lat, lon);
        b.inset_lamp(
            lat,
            lon,
            h + 0.02,
            hp.heading_deg,
            LampColor::Green,
            LightClass::Helipad,
        );
        b.stats.helipad += 1;
    }
}

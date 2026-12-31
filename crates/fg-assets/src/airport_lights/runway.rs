//! Runway, threshold, centerline, TDZ, REIL and PAPI 3D fixtures (C232/C233).

use fg_navdata::{Airport, Papi, Runway, distance_m};
use fg_scene::geo::direct_geod;

use super::{Builder, LampColor, LightClass, PendingPapi};

pub(super) fn angular_diff(a: f64, b: f64) -> f64 {
    let mut d = (a - b).rem_euclid(360.0);
    if d > 180.0 {
        d = 360.0 - d;
    }
    d
}

pub(super) fn find_reciprocal<'a>(
    apt: &'a Airport,
    r: &Runway,
    far: (f64, f64),
) -> Option<&'a Runway> {
    let want = (r.heading_deg + 180.0) % 360.0;
    apt.runways.iter().find(|o| {
        o.id != r.id
            && angular_diff(o.heading_deg, want) < 5.0
            && distance_m(o.lat, o.lon, far.0, far.1) < 30.0
    })
}

pub(super) fn add_runway(b: &mut Builder<'_>, apt: &Airport, r: &Runway, recip: Option<&Runway>) {
    let lat0 = r.lat;
    let lon0 = r.lon;
    let hdg = r.heading_deg;
    let len = r.length_m;
    let width = r.width_m.max(10.0);
    let hdg2 = (hdg + 180.0) % 360.0;
    let displ1 = r.displaced_m;
    let displ2 = recip.map_or(0.0, |o| o.displaced_m);

    // Centreline point and centreline terrain height at station `s` (metres
    // from the physical end at `r.lat/r.lon` along the landing heading).
    let ground = b.ground;
    let fallback = b.fallback_elev;
    let station = move |s: f64| -> (f64, f64, f64) {
        let (clat, clon) = direct_geod(lat0, lon0, hdg, s);
        let h = ground(clat, clon).unwrap_or(fallback);
        (clat, clon, h)
    };
    let side = move |clat: f64, clon: f64, lateral: f64| -> (f64, f64) {
        direct_geod(clat, clon, hdg + 90.0, lateral)
    };

    if r.edge_lights > 0 {
        // ICAO/FAA: 60 m maximum spacing on code 3/4 runways, 30 m on short
        // (< 1200 m) runways.
        let spacing_max = if len >= 1200.0 { 60.0 } else { 30.0 };
        let n = (len / spacing_max).ceil().max(1.0) as usize;
        let spacing = len / n as f64;
        let yellow_len = 600.0_f64.min(len / 3.0);
        for i in 0..=n {
            let s = i as f64 * spacing;
            let (clat, clon, h) = station(s);
            let yellow = s.min(len - s) <= yellow_len;
            let color = if yellow {
                LampColor::Yellow
            } else {
                LampColor::White
            };
            let grass = matches!(r.surface, 3 | 4 | 5 | 12);
            for sign in [-1.0, 1.0] {
                let (lat, lon) = side(clat, clon, sign * (width * 0.5 + 0.8));
                b.pole_lamp(lat, lon, h, hdg, color, LightClass::Runway, grass);
                b.stats.edge += 1;
            }
        }
        // Threshold bars (green toward the approach) and runway-end bars (red
        // toward the runway). With a displaced threshold they are two separate
        // bars: green at the displaced threshold, red at the physical end.
        let bars = ((width / 3.0).ceil() as usize).max(2) + 1;
        for (end_hdg, phys_s, thr_s, displaced) in [
            (hdg, 0.0, displ1, displ1 > 0.5),
            (hdg2, len, len - displ2, displ2 > 0.5),
        ] {
            let (pclat, pclon, ph) = station(phys_s);
            let (clat, clon, h) = station(thr_s);
            for i in 0..bars {
                let t = i as f64 / (bars - 1) as f64;
                let lateral = (t - 0.5) * width;
                if displaced {
                    let (lat, lon) = side(pclat, pclon, lateral);
                    b.bar_lamp(lat, lon, ph, end_hdg, LampColor::Red, 1.0);
                    b.stats.threshold += 1;
                    let (lat, lon) = side(clat, clon, lateral);
                    b.bar_lamp(lat, lon, h, end_hdg, LampColor::Green, -1.0);
                    b.stats.threshold += 1;
                } else {
                    let (lat, lon) = side(clat, clon, lateral);
                    b.threshold_lamp(lat, lon, h, end_hdg);
                    b.stats.threshold += 1;
                }
            }
        }
    }

    if r.center_lights > 0 {
        let spacing = 15.0;
        let n = (len / spacing).floor() as usize;
        for i in 0..=n {
            let s = (i as f64 * spacing).min(len);
            let (clat, clon, h) = station(s);
            let d = s.min(len - s);
            let color = if d < 300.0 {
                LampColor::Red
            } else if d < 900.0 {
                // Alternating red/white, 15 m segments from each end.
                if ((d / 15.0).round() as i64) % 2 == 0 {
                    LampColor::White
                } else {
                    LampColor::Red
                }
            } else {
                LampColor::White
            };
            b.inset_lamp(clat, clon, h + 0.02, hdg, color, LightClass::Runway);
            b.stats.centerline += 1;
        }
    }

    // Touchdown zone lights, on each end that declares them.
    let has_tdz1 = r.tdz_lights > 0;
    let has_tdz2 = recip.is_some_and(|o| o.tdz_lights > 0);
    for (has_tdz, end_s, dir_sign) in [(has_tdz1, displ1, 1.0), (has_tdz2, len - displ2, -1.0)] {
        if !has_tdz {
            continue;
        }
        let mut dist = 150.0;
        while dist <= 900.0 && dist < len * 0.5 {
            let s = end_s + dir_sign * dist;
            if !(0.0..=len).contains(&s) {
                break;
            }
            let (clat, clon, h) = station(s);
            // Pairs of 3-lamp barrettes, inner edge 9 m from the centerline
            // (ICAO touchdown-zone marking spacing), 1.5 m between lamps.
            let inner = 9.0_f64.min(width * 0.5 - 2.0);
            let center = inner + 1.5;
            for sign in [-1.0, 1.0] {
                for k in [-1.5, 0.0, 1.5] {
                    let (lat, lon) = side(clat, clon, sign * center + k);
                    b.inset_lamp(
                        lat,
                        lon,
                        h + 0.02,
                        hdg,
                        LampColor::White,
                        LightClass::Runway,
                    );
                    b.stats.tdz += 1;
                }
            }
            dist += 150.0;
        }
    }

    // Runway end identifier lights, just outside each threshold.
    let reil1 = r.reil > 0;
    let reil2 = recip.is_some_and(|o| o.reil > 0);
    for (on, end_s, end_hdg) in [
        (reil1, displ1 - 10.0, hdg),
        (reil2, len - displ2 + 10.0, hdg2),
    ] {
        if !on {
            continue;
        }
        let (clat, clon) = direct_geod(lat0, lon0, hdg, end_s);
        let h = b.height(clat, clon);
        b.reil_pair(clat, clon, h, end_hdg, width * 0.5 + 6.0);
    }

    // Approach lighting systems (C233): row 100 approach code, per end.
    let appr1 = r.approach_lights;
    let appr2 = recip.map_or(0, |o| o.approach_lights);
    super::approach::add_approach_end(b, lat0, lon0, hdg, displ1, hdg, appr1);
    super::approach::add_approach_end(b, lat0, lon0, hdg, len - displ2, hdg2, appr2);

    // Row 21: PAPI (2/3), PAPI-S (4), VASI (1/5). Wig-wags (6) are added
    // once per airport in `build` because they don't belong to a runway.
    let t1 = direct_geod(lat0, lon0, hdg, displ1);
    let t2 = direct_geod(lat0, lon0, hdg, len - displ2);
    for row in &apt.papis {
        let matches = if !row.runway.is_empty() {
            row.runway.eq_ignore_ascii_case(&r.id)
                || recip.is_some_and(|o| row.runway.eq_ignore_ascii_case(&o.id))
        } else {
            // Newer files omit the runway id on some rows: match by heading
            // and proximity to one of the two thresholds.
            let near = |t: (f64, f64)| distance_m(row.lat, row.lon, t.0, t.1) < 600.0;
            (angular_diff(row.heading_deg, hdg) < 15.0 && near(t1))
                || (angular_diff(row.heading_deg, hdg2) < 15.0 && near(t2))
        };
        if !matches {
            continue;
        }
        match row.code {
            2 | 3 => add_papi(b, row, 4),
            4 => add_papi(b, row, 2),
            1 => add_vasi(b, row, 2),
            5 => add_vasi(b, row, 3),
            _ => {}
        }
    }
}

/// PAPI-style boxes: `boxes` units 9 m apart, each 20' from its neighbour
/// around the glide path (4 = PAPI-4, 2 = PAPI-S / 2-box).
fn add_papi(b: &mut Builder<'_>, papi: &Papi, boxes: usize) {
    let mid = (boxes as f64 - 1.0) * 0.5;
    for i in 0..boxes {
        let lateral = (i as f64 - mid) * 9.0;
        let (lat, lon) = direct_geod(papi.lat, papi.lon, papi.heading_deg + 90.0, lateral);
        let h = b.height(lat, lon);
        let dyn_id = b.papi_box(lat, lon, h, papi.heading_deg);
        b.papis_pending.push(PendingPapi {
            dyn_id,
            lat,
            lon,
            elev_m: h + 0.42,
            transition_deg: papi.glide_deg + (i as f64 - mid) * (20.0 / 60.0),
        });
    }
}

/// VASI bars: `bars` rows (2 or 3) of three lamps, spaced 12 m along the
/// runway direction, each bar turning red/white around the glide path.
fn add_vasi(b: &mut Builder<'_>, vasi: &Papi, bars: usize) {
    let mid = (bars as f64 - 1.0) * 0.5;
    for i in 0..bars {
        let along = (i as f64 - mid) * 12.0;
        let (lat, lon) = direct_geod(vasi.lat, vasi.lon, vasi.heading_deg, along);
        let h = b.height(lat, lon);
        let dyn_id = b.vasi_bar(lat, lon, h, vasi.heading_deg);
        b.papis_pending.push(PendingPapi {
            dyn_id,
            lat,
            lon,
            elev_m: h + 0.46,
            transition_deg: vasi.glide_deg + (i as f64 - mid) * (20.0 / 60.0),
        });
    }
}

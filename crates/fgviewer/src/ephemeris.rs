//! Sun position from `/sim/time/gmt`: night without FlightGear running.
//!
//! FG reference: `/ephemeris/sun/local` (x north, y east, z up, unit vector to
//! the sun) is written by FG's ephemeris every frame. Our animations and the
//! shader read it, but when the viewer runs **alone** (`--jsbsim`, no FG) nobody
//! sets it, so the light fell back to a fixed daytime direction and there was no
//! way to fly at night.
//!
//! Contract
//! --------
//! * input: FG's own `/sim/time/gmt` (ISO-8601, UTC) and the local geodetic
//!   position.
//! * output: the same `[north, east, up]` unit vector FG publishes, or `None`
//!   when the property is missing or unparseable (the caller keeps its fallback).
//! * invariant: the caller only uses this when `/ephemeris/sun/local` is absent,
//!   so a live FlightGear session always wins.
//!
//! `moon_local`/`moon` give the moon too: a low-precision lunar theory (the
//! classical orbital elements plus the main perturbing terms, as in Paul
//! Schlyter's "How to compute planetary positions") accurate to ~0.3° in
//! longitude/latitude — a few pixels in a 60° field of view. The phase is the
//! geocentric elongation from the sun (0 = new, 0.25 first quarter, 0.5 full,
//! 0.75 last quarter) and the illumination fraction `(1 - cos(elongation))/2`.
//!
//! Supported: any date, any latitude/longitude. Accuracy: sun ~0.01° (NOAA),
//! moon ~0.3° (orbital elements + evection/variation/parallactic terms).
//! Not supported: refraction (the sun stays geometrically below the horizon until
//! it sets), lunar libration, topocentric parallax (the moon's ≤1° shift between
//! horizon and zenith), and tracking the aircraft position over a session (the
//! caller recomputes when the time or position changes).

use glam::DVec3;

/// The sun in FG's local frame (`x` north, `y` east, `z` up), unit length.
///
/// `gmt` is FG's `/sim/time/gmt`, e.g. `2026-11-22T22:00:00`.
pub fn sun_local(gmt: &str, lat_deg: f64, lon_deg: f64) -> Option<[f64; 3]> {
    let (year, month, day, hour, minute, second) = parse_gmt(gmt)?;
    let jd = julian_day(year, month, day, hour, minute, second);
    Some(sun_local_jd(jd, lat_deg, lon_deg))
}

/// Split `YYYY-MM-DDTHH:MM:SS` (also with a space, or without seconds).
fn parse_gmt(text: &str) -> Option<(i32, u32, u32, f64, f64, f64)> {
    let text = text.trim();
    let (date, time) = text.split_once(['T', ' '])?;
    let mut d = date.split('-');
    let year: i32 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    let mut t = time.split(':');
    let hour: f64 = t.next()?.parse().ok()?;
    let minute: f64 = t.next().unwrap_or("0").parse().ok()?;
    let second: f64 = t.next().unwrap_or("0").parse().ok()?;
    (1..=12).contains(&month).then_some(())?;
    (1..=31).contains(&day).then_some(())?;
    Some((year, month, day, hour, minute, second))
}

/// Julian day number (UTC), the usual Gregorian formula.
fn julian_day(year: i32, month: u32, day: u32, hour: f64, minute: f64, second: f64) -> f64 {
    let (mut y, mut m) = (year, month as i32);
    if m <= 2 {
        y -= 1;
        m += 12;
    }
    let a = (y as f64 / 100.0).floor();
    let b = 2.0 - a + (a / 4.0).floor();
    let day_fraction = (hour + minute / 60.0 + second / 3600.0) / 24.0;
    (365.25 * f64::from(y + 4716)).floor()
        + (30.6001 * f64::from(m + 1)).floor()
        + f64::from(day)
        + day_fraction
        + b
        - 1524.5
}

/// Low-precision solar position (NOAA): declination and hour angle from the
/// Julian day, then the local `[north, east, up]` vector.
fn sun_local_jd(jd: f64, lat_deg: f64, lon_deg: f64) -> [f64; 3] {
    let n = jd - 2_451_545.0; // days since J2000.0
    let l = (280.460 + 0.985_647_4 * n).rem_euclid(360.0); // mean longitude
    let g = (357.528 + 0.985_600_3 * n).to_radians(); // mean anomaly
    let lambda = (l + 1.915 * g.sin() + 0.020 * (2.0 * g).sin()).to_radians(); // ecliptic longitude
    let eps = (23.439 - 3.563e-7 * n).to_radians(); // obliquity
    let declination = (eps.sin() * lambda.sin()).asin();
    // atan2(y, x): sin(lambda) is the `y`, cos(lambda)·cos(eps) the `x`.
    let right_ascension = lambda.sin().atan2(lambda.cos() * eps.cos());

    // Sidereal time at Greenwich, then the local hour angle.
    let gmst = (280.460_618_37 + 360.985_647_366_29 * n)
        .rem_euclid(360.0)
        .to_radians();
    let hour_angle = gmst + lon_deg.to_radians() - right_ascension;

    let lat = lat_deg.to_radians();
    let (sin_lat, cos_lat) = lat.sin_cos();
    let (sin_dec, cos_dec) = declination.sin_cos();
    let (sin_h, cos_h) = hour_angle.sin_cos();
    // ENU components: up from the altitude, north/east from the azimuth.
    let up = sin_lat * sin_dec + cos_lat * cos_dec * cos_h;
    let north = cos_lat * sin_dec - sin_lat * cos_dec * cos_h;
    let east = -cos_dec * sin_h;
    DVec3::new(north, east, up)
        .normalize_or(DVec3::Y)
        .to_array()
}

/// The moon as the sky pass needs it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moon {
    /// Local ENU unit vector to the moon (`[north, east, up]`).
    pub local: [f64; 3],
    /// Illuminated fraction 0..1 (0 = new, 1 = full).
    pub illumination: f64,
    /// Phase 0..1 (0 = new, 0.25 = first quarter, 0.5 = full, 0.75 = last).
    pub phase: f64,
}

/// The moon in FG's local frame plus its phase, from `/sim/time/gmt`.
pub fn moon(gmt: &str, lat_deg: f64, lon_deg: f64) -> Option<Moon> {
    let (year, month, day, hour, minute, second) = parse_gmt(gmt)?;
    let jd = julian_day(year, month, day, hour, minute, second);
    Some(moon_jd(jd, lat_deg, lon_deg))
}

/// Low-precision lunar position: Schlyter's elements + the largest
/// perturbations, then the ENU projection.
fn moon_jd(jd: f64, lat_deg: f64, lon_deg: f64) -> Moon {
    // Days since 2000 Jan 0.0 (1999-12-31 00:00 UT), Schlyter's epoch.
    let d = jd - 2_451_543.5;
    let rad = std::f64::consts::PI / 180.0;
    let deg = |x: f64| x.to_degrees();

    // Sun elements (needed for the perturbations and the phase).
    let w_sun = 282.9404 + 4.70935e-5 * d;
    let m_sun = (356.0470 + 0.985_600_258_5 * d).rem_euclid(360.0);
    let l_sun = (m_sun + w_sun).rem_euclid(360.0);

    // Moon orbital elements.
    let n_node = (125.1228 - 0.052_953_808_3 * d).rem_euclid(360.0);
    let incl = 5.1454 * rad;
    let w = 318.0634 + 0.164_357_322_3 * d;
    let a = 60.2666; // Earth radii
    let e = 0.054_900;
    let m = (115.3654 + 13.064_992_950_9 * d).rem_euclid(360.0) * rad;

    // Kepler: eccentric anomaly (Newton, 5 iterations is plenty for e < 0.06).
    let mut ea = m;
    for _ in 0..5 {
        ea -= (ea - e * ea.sin() - m) / (1.0 - e * ea.cos());
    }
    let xv = a * (ea.cos() - e);
    let yv = a * (1.0 - e * e).sqrt() * ea.sin();
    let v = yv.atan2(xv);
    let r = (xv * xv + yv * yv).sqrt();

    // Ecliptic coordinates.
    let nr = n_node * rad;
    let u = v + w * rad;
    let xe = r * (nr.cos() * u.cos() - nr.sin() * u.sin() * incl.cos());
    let ye = r * (nr.sin() * u.cos() + nr.cos() * u.sin() * incl.cos());
    let ze = r * u.sin() * incl.sin();
    let mut lon = deg(ye.atan2(xe)).rem_euclid(360.0);
    let mut lat = deg(ze.atan2((xe * xe + ye * ye).sqrt()));

    // Perturbations (degrees): evection, variation, yearly equation, parallactic
    // inequality and the main latitude terms.
    let m_moon_deg = deg(m);
    let l_moon = (n_node + w + m_moon_deg).rem_euclid(360.0);
    let d_mean = (l_moon - l_sun).rem_euclid(360.0);
    let f = (l_moon - n_node).rem_euclid(360.0);
    let sd = |x: f64| (x * rad).sin();
    lon += -1.274 * sd(m_moon_deg - 2.0 * d_mean) + 0.658 * sd(2.0 * d_mean)
        - 0.186 * sd(m_sun)
        - 0.059 * sd(2.0 * m_moon_deg - 2.0 * d_mean)
        - 0.057 * sd(m_moon_deg - 2.0 * d_mean + m_sun)
        + 0.053 * sd(m_moon_deg + 2.0 * d_mean)
        + 0.046 * sd(2.0 * d_mean - m_sun)
        + 0.041 * sd(m_moon_deg - m_sun)
        - 0.035 * sd(d_mean)
        - 0.031 * sd(m_moon_deg + m_sun)
        - 0.015 * sd(2.0 * f - 2.0 * d_mean)
        + 0.011 * sd(m_moon_deg - 4.0 * d_mean);
    lat += -0.173 * sd(f - 2.0 * d_mean)
        - 0.055 * sd(m_moon_deg - f - 2.0 * d_mean)
        - 0.046 * sd(m_moon_deg + f - 2.0 * d_mean)
        + 0.033 * sd(f + 2.0 * d_mean)
        + 0.017 * sd(2.0 * m_moon_deg + f);
    let lon = lon.rem_euclid(360.0) * rad;
    let lat = lat * rad;

    // Ecliptic -> equatorial.
    let n = jd - 2_451_545.0;
    let eps = (23.439 - 3.563e-7 * n).to_radians();
    let (xeq, yeq, zeq) = (
        r * lat.cos() * lon.cos(),
        r * (eps.cos() * lat.cos() * lon.sin() - eps.sin() * lat.sin()),
        r * (eps.sin() * lat.cos() * lon.sin() + eps.cos() * lat.sin()),
    );
    let ra = yeq.atan2(xeq);
    let dec = zeq.atan2((xeq * xeq + yeq * yeq).sqrt());
    let gmst = (280.460_618_37 + 360.985_647_366_29 * n)
        .rem_euclid(360.0)
        .to_radians();
    let ha = gmst + lon_deg.to_radians() - ra;
    let lat_r = lat_deg.to_radians();
    let (sin_lat, cos_lat) = lat_r.sin_cos();
    let (sin_dec, cos_dec) = dec.sin_cos();
    let (sin_h, cos_h) = ha.sin_cos();
    let up = sin_lat * sin_dec + cos_lat * cos_dec * cos_h;
    let north = cos_lat * sin_dec - sin_lat * cos_dec * cos_h;
    let east = -cos_dec * sin_h;
    let local = DVec3::new(north, east, up)
        .normalize_or(DVec3::Y)
        .to_array();

    // Phase from the geocentric elongation: ecliptic longitude of the sun from
    // the same NOAA series used for `sun_local`.
    let lambda_sun = {
        let l = (280.460 + 0.985_647_4 * n).rem_euclid(360.0);
        let g = (357.528 + 0.985_600_3 * n).to_radians();
        (l + 1.915 * g.sin() + 0.020 * (2.0 * g).sin()).rem_euclid(360.0)
    };
    let elongation = (lon.to_degrees() - lambda_sun).rem_euclid(360.0);
    let phase = elongation / 360.0;
    let illumination = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * phase).cos());
    Moon {
        local,
        illumination: illumination.clamp(0.0, 1.0),
        phase,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_accepts_the_forms_fg_writes() {
        assert!(parse_gmt("2026-11-22T22:00:00").is_some());
        assert!(parse_gmt("2026-11-22 22:00").is_some());
        assert!(parse_gmt("2026-11-22").is_none(), "no time is not a time");
        assert!(parse_gmt("2026-13-01T00:00:00").is_none(), "month 13");
        assert!(parse_gmt("nonsense").is_none());
    }

    #[test]
    fn the_sun_is_up_at_local_noon_and_down_at_local_midnight() {
        // Equator, equinox: noon UTC has the sun overhead, midnight below.
        let noon = sun_local_jd(julian_day(2026, 3, 20, 12.0, 0.0, 0.0), 0.0, 0.0);
        let midnight = sun_local_jd(julian_day(2026, 3, 20, 0.0, 0.0, 0.0), 0.0, 0.0);
        assert!(noon[2] > 0.98, "up at noon: {:?}", noon);
        assert!(midnight[2] < -0.98, "down at midnight: {:?}", midnight);
    }

    #[test]
    fn a_winter_night_in_bolzano_has_the_sun_well_below_the_horizon() {
        // The case the maintainer asked for: LOWI, 22:00 UTC in November.
        let v = sun_local("2026-11-22T22:00:00", 47.25, 11.33).expect("parsed");
        assert!(v[2] < -0.6, "sun altitude should be deep below: {:?}", v);
        assert!((v[0] * v[0] + v[1] * v[1] + v[2] * v[2] - 1.0).abs() < 1e-9);
    }

    #[test]
    fn the_sun_moves_from_east_to_west() {
        let morning = sun_local("2026-06-21T06:00:00", 45.0, 0.0).expect("parsed");
        let evening = sun_local("2026-06-21T18:00:00", 45.0, 0.0).expect("parsed");
        assert!(morning[1] > 0.2, "east in the morning: {:?}", morning);
        assert!(evening[1] < -0.2, "west in the evening: {:?}", evening);
    }

    #[test]
    fn the_sun_is_higher_at_noon_in_june_than_in_december() {
        let june = sun_local("2026-06-21T11:00:00", 47.25, 11.33).expect("parsed");
        let december = sun_local("2026-12-21T11:00:00", 47.25, 11.33).expect("parsed");
        assert!(june[2] > december[2] + 0.5, "{june:?} vs {december:?}");
    }

    #[test]
    fn the_moon_is_a_unit_vector_and_rises_and_sets() {
        // Over a day the moon altitude goes from up to down at some point
        // (it transits once a day, like the sun).
        let mut ups = 0;
        let mut downs = 0;
        for hour in 0..24 {
            let m = moon(&format!("2026-06-21T{hour:02}:00:00"), 47.25, 11.33).unwrap();
            let n = (m.local[0].powi(2) + m.local[1].powi(2) + m.local[2].powi(2)).sqrt();
            assert!((n - 1.0).abs() < 1e-9);
            if m.local[2] > 0.1 {
                ups += 1;
            }
            if m.local[2] < -0.1 {
                downs += 1;
            }
        }
        assert!(
            ups > 0 && downs > 0,
            "altitude range: up {ups} down {downs}"
        );
    }

    #[test]
    fn the_moon_phase_is_new_around_the_known_new_moon_and_full_two_weeks_later() {
        // Known new moon: 2000-01-06 18:14 UT; full: 2000-01-21 04:40 UT.
        let new = moon("2000-01-06T18:14:00", 0.0, 0.0).unwrap();
        let new_phase = new.phase.min(1.0 - new.phase);
        assert!(new_phase < 0.03, "new moon phase {:.3}", new.phase);
        assert!(new.illumination < 0.03, "new illum {}", new.illumination);
        let full = moon("2000-01-21T04:40:00", 0.0, 0.0).unwrap();
        assert!(
            (full.phase - 0.5).abs() < 0.03,
            "full phase {:.3}",
            full.phase
        );
        assert!(full.illumination > 0.95, "full illum {}", full.illumination);
    }

    #[test]
    fn at_full_moon_the_moon_is_opposite_the_sun() {
        let gmt = "2000-01-21T04:40:00";
        let moon = moon(gmt, 47.0, 11.0).unwrap();
        let sun = sun_local(gmt, 47.0, 11.0).unwrap();
        let dot = moon.local[0] * sun[0] + moon.local[1] * sun[1] + moon.local[2] * sun[2];
        assert!(
            dot < -0.9,
            "full moon should be opposite the sun: dot {dot}"
        );
    }

    #[test]
    fn the_phase_grows_about_one_cycle_in_a_synodic_month() {
        let a = moon("2026-06-01T00:00:00", 47.0, 11.0).unwrap().phase;
        let b = moon("2026-06-30T00:00:00", 47.0, 11.0).unwrap().phase;
        let mut delta = b - a;
        if delta < 0.0 {
            delta += 1.0;
        }
        assert!(delta > 0.85 && delta < 1.15, "phase advance {delta:.3}");
    }
}

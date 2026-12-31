//! The sim clock in the property tree: UTC, local time and the aircraft's clock.
//!
//! FG reference: `/sim/time/gmt` (ISO-8601 UTC), `/sim/time/utc/{year,month,day,
//! hour,minute,second}`, `/sim/time/elapsed-sec`, and `/instrumentation/clock/
//! indicated-sec`, which the G91's own Waltham A-13A clock counts
//! (`Systems/G91-gauges.xml`, channel *Cockpit Clock*: a washout filter on
//! `indicated-sec` ticks the seconds, so the hands advance because the property
//! changes once per second).
//!
//! Contract
//! --------
//! * input: the time the user asked for (`/sim/time/gmt`, a `--prop` or the
//!   launcher's *Ora del volo*), or the system clock when it is absent, plus the
//!   elapsed sim seconds and the local position.
//! * output: the properties above, written once per second (and at start-up).
//! * invariant: one authority. The sun (`crate::ephemeris`) and the aircraft's
//!   clock read the same `/sim/time/gmt` this module writes, so the night sky and
//!   the cockpit clock can never disagree.
//!
//! Local vs aeronautical time: the *aeronautical* time is UTC (the prime
//! meridian), and `/sim/time/gmt` is exactly that. The *local* time is UTC plus
//! the zone of the place, which here is derived from the longitude rounded to the
//! hour (`round(lon/15)`: LOWI, lon 11.33 → UTC+1, i.e. CET). FG uses the tz
//! database instead (`/sim/time/local-*`); unsupported, and it only matters near
//! a zone border or a DST switch.
//!
//! Supported: any date, leap years, negative (pre-1970) instants.
//! Not supported: leap seconds, DST, and a time zone table.

use fg_props::{PropValue, Tree};
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch, UTC.
pub fn now_utc_secs() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        // Before 1970: only reachable if the machine clock is absurd.
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

/// `(year, month, day, hour, minute, second)` for a Unix instant (civil, UTC).
///
/// Howard Hinnant's `civil_from_days`, exact for the Gregorian calendar.
pub fn civil_from_unix(secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let of_day = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (
        year as i32,
        m as u32,
        d as u32,
        (of_day / 3600) as u32,
        ((of_day % 3600) / 60) as u32,
        (of_day % 60) as u32,
    )
}

/// Unix instant for a civil UTC date and time (`days_from_civil`).
pub fn unix_from_civil(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year } as i64;
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec)
}

/// `YYYY-MM-DDTHH:MM:SS`, the form FG writes into `/sim/time/gmt`.
pub fn iso(secs: i64) -> String {
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}")
}

/// Parse the forms a property or a CLI can carry: `YYYY-MM-DDTHH:MM:SS`,
/// with a space instead of `T`, or without seconds.
pub fn parse_iso(text: &str) -> Option<i64> {
    let text = text.trim().trim_matches('"');
    let (date, time) = text.split_once(['T', ' '])?;
    let mut d = date.split('-');
    let year: i32 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    let mut t = time.split(':');
    let hour: u32 = t.next()?.parse().ok()?;
    let min: u32 = t.next().unwrap_or("0").parse().ok()?;
    let sec: f64 = t.next().unwrap_or("0").parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 {
        return None;
    }
    Some(unix_from_civil(year, month, day, hour, min, sec as u32))
}

/// Seconds since **local** midnight: what the aircraft's clock shows. The
/// `/instrumentation/clock/*` branch is owned by `instruments.rs`, which derives
/// the hands from this number (so the Waltham A-13A shows the time of day, not
/// the session's elapsed time).
pub fn local_seconds_of_day(base: i64, elapsed: f64, lon_deg: f64) -> f64 {
    let now = base + elapsed as i64;
    (now + zone_offset_secs(lon_deg)).rem_euclid(86_400) as f64
}

/// Zone offset of a place from its longitude, rounded to the hour (LOWI → +1 h).
pub fn zone_offset_secs(lon_deg: f64) -> i64 {
    (lon_deg / 15.0).round() as i64 * 3600
}

/// Write the clock properties for `base + elapsed`. Cheap enough for once per
/// second; `base` is the UTC instant the session started from.
pub fn publish(tree: &mut Tree, base: i64, elapsed: f64, lon_deg: f64) {
    let now = base + elapsed as i64;
    let (year, month, day, hour, minute, second) = civil_from_unix(now);
    let zone = zone_offset_secs(lon_deg);
    let local = now + zone;
    let (_, _, _, lh, lm, ls) = civil_from_unix(local);
    let set = |tree: &mut Tree, path: &str, v: PropValue| tree.set(path, v);
    set(tree, "/sim/time/gmt", PropValue::String(iso(now).into()));
    for (path, value) in [
        ("/sim/time/utc/year", f64::from(year)),
        ("/sim/time/utc/month", f64::from(month)),
        ("/sim/time/utc/day", f64::from(day)),
        ("/sim/time/utc/hour", f64::from(hour)),
        ("/sim/time/utc/minute", f64::from(minute)),
        ("/sim/time/utc/second", f64::from(second)),
        ("/sim/time/zone-offset-sec", zone as f64),
        ("/sim/time/local/hour", f64::from(lh)),
        ("/sim/time/local/minute", f64::from(lm)),
        ("/sim/time/local/second", f64::from(ls)),
    ] {
        set(tree, path, PropValue::Float(value));
    }
    let local_text = format!("{lh:02}:{lm:02}:{ls:02}");
    set(
        tree,
        "/sim/time/local-string",
        PropValue::String(local_text.into()),
    );
}

/// The UTC instant the session starts from: `/sim/time/gmt` if the caller set it
/// (the launcher's *Ora del volo* travels as `--prop`), the system clock if not.
pub fn base_from_tree(props: &fg_props::Tree) -> i64 {
    match props.get("/sim/time/gmt") {
        Some(fg_props::PropValue::String(text)) => {
            crate::clock::parse_iso(&text).unwrap_or_else(crate::clock::now_utc_secs)
        }
        _ => crate::clock::now_utc_secs(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_epoch_is_the_epoch() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(unix_from_civil(1970, 1, 1, 0, 0, 0), 0);
        assert_eq!(iso(0), "1970-01-01T00:00:00");
    }

    #[test]
    fn a_leap_day_survives_the_round_trip() {
        let secs = unix_from_civil(2000, 2, 29, 12, 34, 56);
        assert_eq!(civil_from_unix(secs), (2000, 2, 29, 12, 34, 56));
        assert_eq!(iso(secs), "2000-02-29T12:34:56");
        assert_eq!(parse_iso(&iso(secs)), Some(secs));
    }

    #[test]
    fn the_iso_form_accepts_what_fg_and_a_human_write() {
        let night = unix_from_civil(2026, 11, 22, 22, 0, 0);
        assert_eq!(parse_iso("2026-11-22T22:00:00"), Some(night));
        assert_eq!(parse_iso("2026-11-22 22:00"), Some(night));
        assert_eq!(parse_iso("\"2026-11-22T22:00:00\""), Some(night));
        assert_eq!(parse_iso("2026-11-22"), None, "no time is not a time");
        assert_eq!(parse_iso("2026-13-01T00:00:00"), None, "month 13");
    }

    #[test]
    fn the_zone_comes_from_the_longitude() {
        assert_eq!(zone_offset_secs(11.33), 3600, "LOWI is CET");
        assert_eq!(zone_offset_secs(-74.0), -5 * 3600, "New York");
        assert_eq!(zone_offset_secs(0.0), 0);
    }

    #[test]
    fn publishing_writes_the_clock_the_sun_and_the_aircraft_gauge_read() {
        let mut tree = Tree::new();
        let base = unix_from_civil(2026, 11, 22, 21, 0, 0);
        publish(&mut tree, base, 60.0, 11.33);
        let gmt = match tree.get("/sim/time/gmt") {
            Some(PropValue::String(s)) => s.to_string(),
            other => panic!("gmt is a string: {other:?}"),
        };
        assert_eq!(gmt, "2026-11-22T21:01:00", "UTC, not local");
        assert_eq!(tree.get_number("/sim/time/local/hour", -1.0), 22.0);
        assert_eq!(tree.get_number("/sim/time/zone-offset-sec", 0.0), 3600.0);
        // 22:01:00 local: what the G91's clock shows (`instruments.rs` turns this
        // into indicated-hour/minute/second).
        assert_eq!(
            local_seconds_of_day(base, 60.0, 11.33),
            22.0 * 3600.0 + 60.0
        );
    }

    #[test]
    fn the_clock_advances_with_the_elapsed_time() {
        let mut a = Tree::new();
        let mut b = Tree::new();
        let base = unix_from_civil(2026, 1, 1, 0, 0, 0);
        publish(&mut a, base, 0.0, 0.0);
        publish(&mut b, base, 2.5, 0.0);
        assert_eq!(a.get_number("/sim/time/utc/second", -1.0), 0.0);
        assert_eq!(b.get_number("/sim/time/utc/second", -1.0), 2.0);
        assert_eq!(
            b.get_number("/sim/time/utc/minute", -1.0),
            0.0,
            "2 s is not a minute"
        );
    }
}

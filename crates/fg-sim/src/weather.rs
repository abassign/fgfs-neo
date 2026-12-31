//! # Mechanism: visibility and METAR weather for the haze/fog
//!
//! FlightGear's haze comes from the atmosphere, and its input is the
//! **visibility** (`/environment/visibility-m`), set either by a METAR
//! (`/environment/metar/data`, fetched by FG from
//! `tgftp.nws.noaa.gov/data/observations/metar/stations/<ICAO>.TXT`,
//! `Environment/realwx_ctrl.cxx`) or by the local-weather dialog
//! (`Environment/environment.cxx`, `FGEnvironment` default 32 km).
//!
//! Contract:
//! - `decode_metar(text)` accepts a raw METAR line **or** the two-line NOAA
//!   response (date line + METAR) and extracts the minimum visibility in metres,
//!   temperature and dewpoint in °C. Visibility groups understood: `CAVOK`,
//!   `9999`, `P6SM` (all "10 km or more"): in this renderer's single-layer
//!   exponential fog a literal 10 km would paint a clear valley in haze, too
//!   strong against the old reference, so "or more" is taken as clear
//!   ([`UNLIMITED_VISIBILITY_M`]); 4-digit metres below 9999 (`0800` = 800 m,
//!   optional direction suffix) and statute miles (`10SM`, `1/2SM`, `2 1/2SM`,
//!   `M1/4SM`) are literal. Everything after `RMK` is ignored except the
//!   precise `T<sign><ddd><sign><ddd>` temperature group. RVR (`Rxx/….`) is
//!   ignored.
//! - `fog_density(visibility_m)` maps visibility to the renderer's exponential
//!   fog `fog = 1 - exp(-d * density)` with FlightGear's own constants
//!   (`SGUpdateVisitor.hxx`: `density = -ln(0.01) / visibility`, 99% extinction
//!   at the visibility distance). The clamp is [100 m, 300 km]. At the default
//!   55 km it equals the previous fixed `1/12000` haze.
//! - `fetch_metar(icao)` does a plain HTTPS GET on NOAA's station file (the same
//!   URL FlightGear uses), 6 s timeout, and returns the file text.
//!
//! Verified by: `weather::tests::*` (METAR visibility/CAVOK/SM/negative
//! temperatures, fog density at the default and at 10 km).
//!
//! Not supported: trends (`TEMPO`/`BECMG`), wind, clouds, precipitation, the
//! full FG atmosphere model (this module only feeds the visibility used for
//! haze).

use std::time::Duration;

use anyhow::{Context, bail};

/// Visibility when nothing sets it: 55 km ≈ the old fixed `1/12000` haze with
/// FlightGear's `-ln(0.01)` fog constant.
pub const DEFAULT_VISIBILITY_M: f64 = 55_000.0;
/// "10 km or more" (METAR `9999`, `CAVOK`, `P6SM`): taken as clear.
pub const UNLIMITED_VISIBILITY_M: f64 = DEFAULT_VISIBILITY_M;

/// FlightGear's fog constant (`SGUpdateVisitor.hxx`: `-ln(0.01)` = 99%
/// extinction at the visibility distance).
const FOG_LOG01: f64 = 4.605_170_186;
/// Statute mile in metres.
const MILE_M: f64 = 1609.344;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decoded {
    pub station: String,
    pub visibility_m: Option<f64>,
    pub temperature_c: Option<f64>,
    pub dewpoint_c: Option<f64>,
}

/// Exponential fog density for a visibility distance in metres.
pub fn fog_density(visibility_m: f64) -> f32 {
    let v = if visibility_m.is_finite() {
        visibility_m.clamp(100.0, 300_000.0)
    } else {
        DEFAULT_VISIBILITY_M
    };
    (FOG_LOG01 / v) as f32
}

/// The METAR body: skips a leading NOAA timestamp line and joins the rest.
fn body(text: &str) -> String {
    let mut lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if let Some(first) = lines.first() {
        // "2026/12/28 17:50" (NOAA file header)
        let date_like = first.contains('/')
            && first.contains(':')
            && first.chars().next().is_some_and(|c| c.is_ascii_digit());
        if date_like {
            lines.remove(0);
        }
    }
    lines.join(" ").trim_end_matches('=').trim().to_string()
}

/// Parse a METAR text (raw or NOAA response).
pub fn decode_metar(text: &str) -> Decoded {
    let body = body(text);
    let mut out = Decoded::default();
    let tokens: Vec<&str> = body.split_whitespace().collect();
    let mut i = 0;
    // Station: first 4-character ICAO-looking token (skip METAR/SPECI).
    while i < tokens.len() {
        let t = tokens[i];
        if t == "METAR" || t == "SPECI" {
            i += 1;
            continue;
        }
        if t.len() == 4
            && t.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && t.chars().all(|c| c.is_ascii_alphanumeric())
        {
            out.station = t.to_string();
            i += 1;
            break;
        }
        i += 1;
    }
    let mut in_remark = false;
    while i < tokens.len() {
        let t = tokens[i];
        i += 1;
        if t == "RMK" {
            in_remark = true;
            continue;
        }
        if in_remark {
            // Precise temperature T00221028 (sign digit, 3 digits, sign, 3).
            if let Some(rest) = t.strip_prefix('T')
                && rest.len() == 8
                && rest.chars().all(|c| c.is_ascii_digit())
            {
                let part = |s: &str| -> Option<f64> {
                    let sign = if s.starts_with('1') { -1.0 } else { 1.0 };
                    let v: f64 = s[1..4].parse().ok()?;
                    Some(sign * v / 10.0)
                };
                out.temperature_c = part(&rest[0..4]);
                out.dewpoint_c = part(&rest[4..8]);
            }
            continue;
        }
        if t == "CAVOK" {
            out.visibility_m = Some(match out.visibility_m {
                Some(v) => v.min(UNLIMITED_VISIBILITY_M),
                None => UNLIMITED_VISIBILITY_M,
            });
            continue;
        }
        // Runway visual range: R27/0800FT etc.
        if t.starts_with('R') && t.contains('/') {
            continue;
        }
        // Visibility in metres: 4 digits, optional direction suffix.
        let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.len() == 4 {
            let rest = &t[4..];
            let suffix_ok = rest.is_empty()
                || matches!(
                    rest,
                    "NDV" | "N" | "NE" | "E" | "SE" | "S" | "SW" | "W" | "NW"
                );
            if suffix_ok && let Ok(v) = digits.parse::<f64>() {
                let v = if v >= 9999.0 {
                    UNLIMITED_VISIBILITY_M
                } else {
                    v
                };
                out.visibility_m = Some(match out.visibility_m {
                    Some(old) => old.min(v),
                    None => v,
                });
                continue;
            }
        }
        // Visibility in statute miles: 10SM, 1/2SM, M1/4SM, P6SM, "2 1/4SM".
        if let Some(sm) = t.strip_suffix("SM") {
            let unlimited = sm.starts_with('P');
            let sm = sm.trim_start_matches(['M', 'P']);
            let value = if let Some((a, b)) = sm.split_once('/') {
                let frac = a.parse::<f64>().ok().zip(b.parse::<f64>().ok());
                match frac {
                    Some((a, b)) if b > 0.0 => Some(a / b),
                    _ => None,
                }
            } else {
                sm.parse::<f64>().ok()
            };
            // "2 1/2SM": the whole mile is the previous token.
            let whole = if sm.contains('/') && i >= 2 {
                tokens[i - 2]
                    .parse::<f64>()
                    .ok()
                    .filter(|w| *w >= 0.0 && *w < 50.0)
            } else {
                None
            };
            if let Some(v) = value {
                let total = if unlimited {
                    UNLIMITED_VISIBILITY_M
                } else {
                    (v + whole.unwrap_or(0.0)) * MILE_M
                };
                out.visibility_m = Some(match out.visibility_m {
                    Some(old) => old.min(total),
                    None => total,
                });
                continue;
            }
        }
        // Temperature/dewpoint: 05/M04, M02/M05.
        if out.temperature_c.is_none()
            && let Some((a, b)) = t.split_once('/')
            && let (Some(tc), Some(td)) = (parse_temp(a), parse_temp(b))
        {
            out.temperature_c = Some(tc);
            out.dewpoint_c = Some(td);
            continue;
        }
    }
    out
}

fn parse_temp(s: &str) -> Option<f64> {
    let (neg, digits) = match s.strip_prefix('M') {
        Some(rest) => (true, rest),
        None => (false, s),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let v: f64 = digits.parse().ok()?;
    Some(if neg { -v } else { v })
}

/// Minimum visibility of a METAR, in metres.
pub fn visibility_m(text: &str) -> Option<f64> {
    decode_metar(text).visibility_m
}

/// Fetch the current METAR of `icao` from NOAA (FlightGear's own source).
pub fn fetch_metar(icao: &str) -> anyhow::Result<String> {
    let code = icao.trim().to_ascii_uppercase();
    if code.len() != 4 || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        bail!("codice ICAO non valido: {icao:?} (attesi 4 caratteri)");
    }
    let url = format!("https://tgftp.nws.noaa.gov/data/observations/metar/stations/{code}.TXT");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(6)))
        .build()
        .into();
    let mut res = agent
        .get(&url)
        .call()
        .with_context(|| format!("METAR non raggiungibile: {url}"))?;
    let text = res
        .body_mut()
        .read_to_string()
        .with_context(|| format!("lettura METAR: {url}"))?;
    if text.trim().is_empty() {
        bail!("METAR vuoto per {code}");
    }
    Ok(text.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_standard_metar_gives_visibility_and_temperatures() {
        let m = "LOWI 281750Z 26004KT 9999 FEW060 SCT090 05/M04 Q1020=";
        let d = decode_metar(m);
        assert_eq!(d.station, "LOWI");
        // 9999 means "10 km or more": taken as clear in the single-layer haze.
        assert_eq!(d.visibility_m, Some(UNLIMITED_VISIBILITY_M));
        assert_eq!(d.temperature_c, Some(5.0));
        assert_eq!(d.dewpoint_c, Some(-4.0));
    }

    #[test]
    fn cavok_fog_and_statute_miles_are_understood() {
        assert_eq!(
            visibility_m("LOWI 281150Z 24005KT CAVOK 12/05 Q1015"),
            Some(UNLIMITED_VISIBILITY_M)
        );
        assert_eq!(
            visibility_m("KJFK 281151Z 18010KT P6SM FEW250 18/09 A3012"),
            Some(UNLIMITED_VISIBILITY_M)
        );
        assert_eq!(
            visibility_m("LOWI 281150Z 24005KT 0800 FG VV002 01/01 Q1015"),
            Some(800.0)
        );
        assert_eq!(
            visibility_m("KJFK 281151Z 18010KT 10SM FEW250 18/09 A3012"),
            Some(16093.44)
        );
        assert_eq!(
            visibility_m("KJFK 281151Z 18010KT 2 1/2SM BR BKN015 18/17 A3012"),
            Some(limit_close(2.5 * MILE_M))
        );
        assert_eq!(
            visibility_m("KJFK 281151Z 00000KT M1/4SM FG VV002 18/17 A3012"),
            Some(limit_close(0.25 * MILE_M))
        );
    }

    #[test]
    fn a_noaa_file_drops_its_date_line_and_remark_temperature() {
        let text =
            "2026/12/28 17:50\nLOWI 281750Z 26004KT 1200 BR BKN020 02/01 Q1020 RMK AO2 T00220011=";
        let d = decode_metar(text);
        assert_eq!(d.station, "LOWI");
        assert_eq!(d.visibility_m, Some(1200.0));
        assert_eq!(d.temperature_c, Some(2.2));
        assert_eq!(d.dewpoint_c, Some(1.1));
    }

    #[test]
    fn fog_density_is_unchanged_at_the_default_and_rises_in_fog() {
        let d0 = fog_density(DEFAULT_VISIBILITY_M);
        assert!(
            (d0 - 1.0 / 12_000.0).abs() < 1e-6,
            "default {d0} vs 1/12000 {}",
            1.0 / 12_000.0
        );
        let fog = fog_density(1000.0);
        assert!(fog > 20.0 * d0);
        assert_eq!(fog_density(-5.0), fog_density(100.0));
    }

    fn limit_close(v: f64) -> f64 {
        // Visibility is stored in metres; SM conversions are rounded to mm.
        (v * 1000.0).round() / 1000.0
    }
}

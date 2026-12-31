//! # Mechanism: geodetic CLI arguments (`--at`, `--focus`, `--eye`)
//!
//! The launcher and the benches pass positions as comma-separated numbers
//! (`LAT,LON,ALT[,HDG[,PITCH[,ROLL]]]`); these helpers parse them with the
//! error context the caller logs, so the accepted shapes live in one place.
//!
//! Contract: `parse_geod` needs exactly 3 numbers (LAT,LON,ALT in degrees and
//! metres); `parse_at6` accepts 4 or 6 numbers (pitch/roll default 0).

use anyhow::{Context, bail};

pub fn parse_geod(s: &str) -> anyhow::Result<(f64, f64, f64)> {
    let v: Vec<f64> = s
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .with_context(|| format!("coordinate non valide: {s:?} (atteso LAT,LON,ALT)"))?;
    if v.len() != 3 {
        bail!("coordinate non valide: {s:?} (atteso LAT,LON,ALT)");
    }
    Ok((v[0], v[1], v[2]))
}

/// `LAT,LON,ALT,HDG` or `LAT,LON,ALT,HDG,PITCH,ROLL` (degrees).
pub fn parse_at6(s: &str) -> anyhow::Result<(f64, f64, f64, f64, f64, f64)> {
    let v: Vec<f64> = s
        .split(',')
        .map(|p| p.trim().parse::<f64>())
        .collect::<Result<_, _>>()
        .with_context(|| format!("--at non valido: {s:?}"))?;
    match v.len() {
        4 => Ok((v[0], v[1], v[2], v[3], 0.0, 0.0)),
        6 => Ok((v[0], v[1], v[2], v[3], v[4], v[5])),
        _ => anyhow::bail!("--at: attesi LAT,LON,ALT,HDG[,PITCH[,ROLL]], ricevuto {s:?}"),
    }
}

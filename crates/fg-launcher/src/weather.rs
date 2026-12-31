//! # Mechanism: the launcher's weather (visibility/haze) like FlightGear's
//!
//! Two ways, as in FlightGear:
//! - **local weather**: the operator sets visibility (km), temperature and
//!   dewpoint in the *Meteo* tab; the launcher passes them as FG's own
//!   properties (`/environment/visibility-m`, `/environment/temperature-degc`,
//!   `/environment/dewpoint-degc`);
//! - **real METAR**: by ICAO code the launcher fetches the current observation
//!   from NOAA (`tgftp.nws.noaa.gov`, the source FG's `realwx` uses), sends the
//!   raw text as `/environment/metar/data` plus the decoded visibility
//!   (`/environment/visibility-m`, `/environment/metar/min-visibility-m`) and
//!   temperatures. If the fetch fails the manual values (or the default) are
//!   used and the reason goes to the log.
//!
//! Contract:
//! - `WeatherMemory` is persisted in `launcher-memory.json`
//!   (`weather: { mode, visibility_km, temperature_c, dewpoint_c, icao, metar,
//!   fetched_icao }`); mode `""`/`default` sends nothing at start-up, `locale`
//!   sends the manual values, `metar` uses the METAR;
//! - a METAR is fetched when missing or when the ICAO changed
//!   (`fetched_icao`), so starting a render with mode `metar` is automatic;
//! - `POST /api/metar {"icao": "LOWI"}` fetches and decodes on demand for the
//!   page (no network from the browser: CORS and no key);
//! - changing the weather while a renderer window is running applies it
//!   **live** through the viewer control socket (`POST /api/memory` → `set
//!   /environment/…` on port 8095): the viewer reads the visibility every
//!   frame. Switching back to `default` writes the 55 km visibility so the
//!   previous override is cleared.
//!
//! Verified by: `weather::tests::*` and `fg_sim::weather::tests` (parser).

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WeatherMemory {
    /// `""`/`default`, `locale` or `metar`.
    #[serde(default)]
    pub mode: String,
    /// Manual visibility, kilometres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility_km: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dewpoint_c: Option<f64>,
    /// Station of the METAR (ICAO).
    #[serde(default)]
    pub icao: String,
    /// Raw METAR text (NOAA file) — FG's `/environment/metar/data`.
    #[serde(default)]
    pub metar: String,
    /// ICAO the current `metar` was fetched for.
    #[serde(default)]
    pub fetched_icao: String,
}

/// `POST /api/metar`: fetch the METAR of `icao` and answer decoded values.
pub fn api_metar(body: &[u8]) -> Result<Value> {
    let v: Value = if body.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(body).context("JSON della richiesta")?
    };
    let icao = v.get("icao").and_then(Value::as_str).unwrap_or("").trim();
    if icao.is_empty() {
        bail!("serve il codice ICAO dell'aeroporto (es. LOWI)");
    }
    let mut wx = WeatherMemory::default();
    wx.fetch_and_refresh(icao)
}

impl WeatherMemory {
    /// Fetch the METAR of `icao` and update this memory from it.
    pub fn fetch_and_refresh(&mut self, icao: &str) -> Result<Value> {
        let code = icao.trim().to_ascii_uppercase();
        let text = fg_sim::weather::fetch_metar(&code)?;
        let d = fg_sim::weather::decode_metar(&text);
        self.icao = code.clone();
        self.fetched_icao = code.clone();
        self.metar = text.clone();
        self.mode = "metar".into();
        if let Some(v) = d.visibility_m {
            self.visibility_km = Some((v / 100.0).round() / 10.0);
        }
        self.temperature_c = d.temperature_c.or(self.temperature_c);
        self.dewpoint_c = d.dewpoint_c.or(self.dewpoint_c);
        Ok(json!({
            "ok": true,
            "icao": code,
            "metar": text,
            "station": d.station,
            "visibility_m": d.visibility_m,
            "visibility_km": self.visibility_km,
            "temperature_c": d.temperature_c,
            "dewpoint_c": d.dewpoint_c,
        }))
    }

    /// Properties from the current state, **without** any network access
    /// (used for the live control socket and by `resolve` after a fetch).
    pub fn props(&self) -> Vec<(String, String)> {
        match self.mode.as_str() {
            "metar" => {
                let d = fg_sim::weather::decode_metar(&self.metar);
                let mut props: Vec<(String, String)> = Vec::new();
                if !self.metar.trim().is_empty() {
                    // One line: the control socket and `--prop` are line/arg
                    // based, the NOAA file has a date line before the METAR.
                    let one_line = self.metar.split_whitespace().collect::<Vec<_>>().join(" ");
                    props.push(("/environment/metar/data".into(), one_line));
                    if !self.icao.is_empty() {
                        props.push(("/environment/metar/station-id".into(), self.icao.clone()));
                    }
                    if let Some(v) = d.visibility_m {
                        props.push(("/environment/metar/min-visibility-m".into(), v.to_string()));
                    }
                }
                let vis_m = d
                    .visibility_m
                    .or_else(|| self.visibility_km.filter(|k| *k > 0.0).map(|k| k * 1000.0));
                if let Some(v) = vis_m {
                    props.push(("/environment/visibility-m".into(), v.to_string()));
                }
                if let Some(t) = d.temperature_c.or(self.temperature_c) {
                    props.push(("/environment/temperature-degc".into(), t.to_string()));
                }
                if let Some(td) = d.dewpoint_c.or(self.dewpoint_c) {
                    props.push(("/environment/dewpoint-degc".into(), td.to_string()));
                }
                props
            }
            "locale" => {
                let mut props: Vec<(String, String)> = Vec::new();
                if let Some(km) = self.visibility_km.filter(|k| k.is_finite() && *k > 0.0) {
                    props.push((
                        "/environment/visibility-m".into(),
                        (km * 1000.0).to_string(),
                    ));
                }
                if let Some(t) = self.temperature_c.filter(|v| v.is_finite()) {
                    props.push(("/environment/temperature-degc".into(), t.to_string()));
                }
                if let Some(td) = self.dewpoint_c.filter(|v| v.is_finite()) {
                    props.push(("/environment/dewpoint-degc".into(), td.to_string()));
                }
                props
            }
            _ => Vec::new(),
        }
    }

    /// Push the current weather to a running viewer window (`set` on the
    /// control socket). Returns `false` when no viewer answers. `default` writes
    /// the 55 km visibility so a previous override is cleared.
    pub fn push_live(&self) -> bool {
        let mut props = self.props();
        if props.is_empty() && !matches!(self.mode.as_str(), "metar" | "locale") {
            props.push((
                "/environment/visibility-m".into(),
                fg_sim::weather::DEFAULT_VISIBILITY_M.to_string(),
            ));
        }
        let mut reached = false;
        for (path, value) in props {
            // One line: the control socket is line-based, the METAR is not.
            let one_line = value.split_whitespace().collect::<Vec<_>>().join(" ");
            if crate::viewer_api(&format!("set {path} {one_line}")).is_some() {
                reached = true;
            }
        }
        reached
    }

    /// Resolve the properties to pass to `fgviewer --prop`, fetching a METAR
    /// when needed. `log` receives a human-readable line for the launcher log.
    pub fn resolve(&mut self, log: &mut dyn FnMut(&str)) -> Vec<(String, String)> {
        if self.mode == "metar" {
            let code = self.icao.trim().to_ascii_uppercase();
            self.icao = code.clone();
            let need =
                code.len() == 4 && (self.metar.trim().is_empty() || self.fetched_icao != code);
            if need {
                match self.fetch_and_refresh(&code) {
                    Ok(v) => log(&format!(
                        "METAR {code}: visibilità {} m, {}°C / {}°C",
                        v.get("visibility_m")
                            .and_then(Value::as_f64)
                            .map(|x| format!("{x:.0}"))
                            .unwrap_or_else(|| "?".into()),
                        v.get("temperature_c")
                            .and_then(Value::as_f64)
                            .map(|x| format!("{x:.1}"))
                            .unwrap_or_else(|| "?".into()),
                        v.get("dewpoint_c")
                            .and_then(Value::as_f64)
                            .map(|x| format!("{x:.1}"))
                            .unwrap_or_else(|| "?".into()),
                    )),
                    Err(e) => log(&format!(
                        "METAR {code} non scaricato ({e:#}): uso {}",
                        if self.visibility_km.is_some() {
                            "la visibilità manuale"
                        } else {
                            "la visibilità di default"
                        }
                    )),
                }
            }
        }
        self.props()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(props: &'a [(String, String)], k: &str) -> Option<&'a str> {
        props.iter().find(|(p, _)| p == k).map(|(_, v)| v.as_str())
    }

    #[test]
    fn local_mode_sends_visibility_and_temperatures() {
        let wx = WeatherMemory {
            mode: "locale".into(),
            visibility_km: Some(15.0),
            temperature_c: Some(12.0),
            dewpoint_c: Some(4.0),
            ..Default::default()
        };
        let props = wx.props();
        assert_eq!(get(&props, "/environment/visibility-m"), Some("15000"));
        assert_eq!(get(&props, "/environment/temperature-degc"), Some("12"));
        assert_eq!(get(&props, "/environment/dewpoint-degc"), Some("4"));
        assert_eq!(get(&props, "/environment/metar/data"), None);
    }

    #[test]
    fn metar_mode_sends_the_raw_metar_and_its_visibility_without_network() {
        let mut wx = WeatherMemory {
            mode: "metar".into(),
            icao: "LOWI".into(),
            fetched_icao: "LOWI".into(),
            metar: "2026/12/28 17:50\nLOWI 281750Z 26004KT 0800 FG 01/01 Q1020=".into(),
            ..Default::default()
        };
        let props = wx.resolve(&mut |_| {});
        assert!(get(&props, "/environment/metar/data").is_some());
        assert_eq!(get(&props, "/environment/visibility-m"), Some("800"));
        assert_eq!(
            get(&props, "/environment/metar/min-visibility-m"),
            Some("800")
        );
        assert_eq!(get(&props, "/environment/temperature-degc"), Some("1"));
        // The live path must be one line (the control socket is line-based).
        for (_, v) in wx.props() {
            assert!(!v.contains('\n'), "newline in live value {v:?}");
        }
        wx.mode = "default".into();
        assert!(wx.props().is_empty());
    }
}

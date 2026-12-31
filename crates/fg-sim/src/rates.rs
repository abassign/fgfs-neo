//! Per-property rate of change, and the streams it implies (C107).
//!
//! A cockpit channel cannot be uniform. A command is a **rare edge** (mostly
//! constant, then a jump), flight data moves at tens of Hz, a control surface or
//! a needle at hundreds. Publishing everything at the maximum rate wastes
//! bandwidth and JSBSim's formatting time, so the properties are split into three
//! streams by their **measured** rate of change:
//!
//! * `fast`  - moves a large fraction of its own magnitude every second
//!   (surfaces, needles, gear compression);
//! * `medium` - flight data (attitude, speeds, thrust);
//! * `slow`  - fuel levels, switch states, everything that is a step now and
//!   then.
//!
//! The classification is learned from measurements (see [`RateTable`]), cached
//! per aircraft, and applied on the next start: JSBSim's `<output>` list is fixed
//! when the process starts, so repartitioning live would mean restarting the
//! physics. A **bursty** property (rare but real steps) is never put in `slow`:
//! a switch would otherwise arrive up to a quarter of a second late.

use std::collections::HashMap;

/// One stream of properties, sent by JSBSim at a fixed rate.
#[derive(Clone, Debug)]
pub struct StreamSpec {
    pub rate_hz: u32,
    pub port: u16,
    pub paths: Vec<String>,
}

impl StreamSpec {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}

/// The rate levels, fastest first (C109).
///
/// Three classes were too coarse for analogue needles: at 48 Hz a needle steps
/// every 21 ms, i.e. every 1.3 frames, which reads as a stutter. Ten levels keep
/// each property close to what it needs, and a level change (when a property is
/// reclassified) is a much smaller jump.
pub const LEVELS_HZ: [u32; 10] = [256, 192, 128, 96, 64, 48, 32, 24, 16, 8];

/// Relative speed of change (of itself per second) needed to sit at each level.
/// Geometric decay: a needle that sweeps half its range per second is level 1.
const LEVEL_SPEED: [f64; 10] = [2.0, 1.0, 0.5, 0.25, 0.12, 0.05, 0.025, 0.01, 0.004, 0.0];

/// Index of the level a property belongs to, from its relative speed.
pub fn level_for_speed(relative: f64) -> usize {
    for (index, threshold) in LEVEL_SPEED.iter().enumerate() {
        if relative >= *threshold {
            return index;
        }
    }
    LEVELS_HZ.len() - 1
}

/// Slowest level a path may be put in, from its name alone.
///
/// This is a **floor on the rate** (a maximum level index): a measurement taken
/// while the aircraft is parked says "nothing moves", and without the floor the
/// first flight would be starved. `min(measured, floor)`.
pub fn floor_max_level(path: &str) -> usize {
    let p = path.trim_start_matches('/');
    let starts = |prefix: &str| p.starts_with(prefix);
    let has = |needle: &str| p.contains(needle);
    if (starts("fcs/") && (has("-pos") || has("-cmd")))
        || (starts("gear/unit") && (has("compression") || has("stroke")))
        || (starts("propulsion/") && (has("/n1") || has("/n2") || has("thrust") || has("rpm")))
    {
        return 0; // control surfaces and engine spools: full rate
    }
    // Flight data: needles read them, and 96 Hz is smooth even without the
    // first-order filter.
    if starts("attitude/")
        || starts("velocities/")
        || starts("accelerations/")
        || starts("position/")
        || starts("aero/")
    {
        return 3; // 96 Hz
    }
    // Mechanical animations that follow flight data (canopy, doors, chute).
    if starts("systems/canopy/") || starts("systems/dragchute/") || has("-pos-lag") {
        return 4; // 64 Hz
    }
    if starts("systems/manual-switches/")
        || has("/tank")
        || has("contents")
        || starts("instrumentation/")
        || has("light")
        || has("switch")
        || has("flag")
    {
        return 9; // steps and near constants
    }
    5 // gauges and everything unknown: 48 Hz
}

/// The rate levels with their properties, as cached on disk.
#[derive(Clone, Debug, Default)]
pub struct Classes {
    /// `levels[i]` = properties sent at `LEVELS_HZ[i]`.
    pub levels: Vec<Vec<String>>,
    /// The request list the split was learned for. JSBSim **silently drops** the
    /// properties its model does not have, so the levels alone cannot tell
    /// whether the split still matches what a run asks for (C155).
    pub requested: Vec<String>,
}

impl Classes {
    /// One stream per non-empty level, at `fastest_hz` scaled from [`LEVELS_HZ`].
    pub fn streams(&self, first_port: u16, fastest_hz: u32) -> Vec<StreamSpec> {
        let scale = f64::from(fastest_hz.max(1)) / f64::from(LEVELS_HZ[0]);
        let mut out = Vec::new();
        for (index, paths) in self.levels.iter().enumerate() {
            if paths.is_empty() {
                continue;
            }
            let rate = ((f64::from(LEVELS_HZ[index]) * scale).round() as u32).max(2);
            out.push(StreamSpec {
                rate_hz: rate,
                // Ports stay aligned with the level index, so a cached
                // classification does not depend on which levels are non-empty.
                port: first_port + index as u16,
                paths: paths.clone(),
            });
        }
        out
    }

    /// `(level index, rate)` for a path, when it is classified.
    pub fn level_of(&self, path: &str) -> Option<(usize, u32)> {
        self.levels
            .iter()
            .position(|paths| paths.iter().any(|p| p == path))
            .map(|index| (index, LEVELS_HZ[index]))
    }

    pub fn total(&self) -> usize {
        self.levels.iter().map(Vec::len).sum()
    }

    /// Was this split learned for the same request list?
    ///
    /// The cache is written by a learning run and reused afterwards, so a path
    /// that a later change adds (a new animation, a property the aircraft's own
    /// Nasal reads) is not in it: JSBSim's `<output>` list is fixed when the
    /// process starts, and such a property would never be streamed — the
    /// script's `getprop` returns `nil` and the mechanism it drives stops
    /// silently. A cache learned for a different request is stale and relearned
    /// (C155).
    /// Was this split learned for the same request list, **and does it actually
    /// stream every path**?
    ///
    /// The second half is not redundant: a path that was not present during the
    /// measurement (the FDM did not know it yet: a property the aircraft creates
    /// at run time, or one that only exists after the glue seeds it) never got an
    /// entry, so it was in `requested` but in **no level** — asked for, never
    /// streamed, `getprop` = `nil`, and the mechanism behind it stopped silently
    /// (measured: 484 requested, 459 streamed, `controls/engines/engine/throttle`
    /// among the missing, C169).
    pub fn covers(&self, paths: &[String]) -> bool {
        self.requested.len() == paths.len()
            && paths.iter().all(|path| self.requested.contains(path))
            && paths.iter().all(|path| {
                self.levels
                    .iter()
                    .any(|level| level.iter().any(|p| p == path))
            })
    }

    pub fn to_json(&self) -> String {
        serde_json::json!({
            "version": 3,
            "rates": LEVELS_HZ,
            "levels": self
                .levels
                .iter()
                .map(|paths| paths
                    .iter()
                    .map(|p| serde_json::Value::String(p.clone()))
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            "requested": self
                .requested
                .iter()
                .map(|p| serde_json::Value::String(p.clone()))
                .collect::<Vec<_>>(),
        })
        .to_string()
    }

    pub fn from_json(text: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(text).ok()?;
        // Only the current layout is understood: the three-class cache of C107 and
        // the version without the request list are both stale (C155).
        if value.get("version").and_then(|v| v.as_u64()) != Some(3) {
            return None;
        }
        let requested = value
            .get("requested")?
            .as_array()?
            .iter()
            .filter_map(|p| p.as_str().map(str::to_string))
            .collect::<Vec<_>>();
        let levels = value
            .get("levels")?
            .as_array()?
            .iter()
            .map(|level| {
                level
                    .as_array()
                    .map(|paths| {
                        paths
                            .iter()
                            .filter_map(|p| p.as_str().map(str::to_string))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>();
        (!levels.is_empty()).then_some(Self { levels, requested })
    }
}

/// One property's measured behaviour.
#[derive(Clone, Debug, Default)]
struct Entry {
    last: Option<f64>,
    /// EWMA of `|Δvalue| / Δt` (units per second).
    speed: f64,
    /// EWMA of `|value|`, used to make the speed relative (a fuel level of 500
    /// moving by 1/s is slow; a switch moving 1/s is not).
    magnitude: f64,
    /// Fraction of samples where the value actually changed.
    changed: f64,
    samples: u64,
}

/// The measured rate of change of every property seen so far.
#[derive(Clone, Debug, Default)]
pub struct RateTable {
    entries: HashMap<String, Entry>,
    /// Smoothing factor of the exponential average (≈ 1 s at 256 Hz).
    alpha: f64,
}

impl RateTable {
    pub fn new(alpha: f64) -> Self {
        Self {
            entries: HashMap::new(),
            alpha: alpha.clamp(1e-4, 1.0),
        }
    }

    /// Feed one sample (`dt` seconds since the previous one).
    pub fn update(&mut self, path: &str, value: f64, dt: f64) {
        let alpha = self.alpha;
        let entry = self.entries.entry(path.to_string()).or_default();
        entry.samples += 1;
        entry.magnitude += alpha * (value.abs() - entry.magnitude);
        let Some(last) = entry.last else {
            entry.last = Some(value);
            return;
        };
        if dt > 0.0 {
            let delta = (value - last).abs();
            entry.speed += alpha * (delta / dt - entry.speed);
            let moved = if delta > 0.0 { 1.0 } else { 0.0 };
            entry.changed += alpha * (moved - entry.changed);
        }
        entry.last = Some(value);
    }

    /// Rate level of one property: `min(measured, floor)` (lower index = faster).
    pub fn level_of(&self, path: &str) -> usize {
        self.measured_level(path).min(floor_max_level(path))
    }

    /// Level implied by the measurement alone.
    pub fn measured_level(&self, path: &str) -> usize {
        let Some(entry) = self.entries.get(path) else {
            // Never seen: keep it at the fastest level so nothing goes stale.
            return 0;
        };
        if entry.samples < 8 {
            return 0;
        }
        // "How much of itself per second": 1.0 means it changes as much as its
        // own magnitude every second, which is what a needle does. Values that
        // live around zero (normed positions) use a floor, otherwise the ratio
        // would explode.
        let relative = entry.speed / entry.magnitude.max(0.05);
        if entry.changed < 0.0001 {
            // Essentially constant (a resting fuel level, a flag): the slowest
            // level - JSBSim prints six decimals, so a value at rest does not even
            // register as "changed".
            return LEVELS_HZ.len() - 1;
        }
        if entry.changed < 0.2 {
            // Rare but real steps (a switch, a door): 48 Hz, so the edge shows
            // within one frame instead of a quarter of a second.
            return level_for_speed(0.05);
        }
        level_for_speed(relative)
    }

    /// The whole table, split in three lists (sorted, so the cache is stable).
    ///
    /// The measured class is combined with a **name-based floor**: a flight
    /// learned on a parked aircraft would put everything in `slow` (nothing
    /// moves), and the first flight would then be starved. The floor says what a
    /// path *can* do; the measurement can only raise it.
    /// The measured split, tagged with the request list it was learned for.
    pub fn classes_with(&self, requested: &[String]) -> Classes {
        let mut levels: Vec<Vec<String>> = vec![Vec::new(); LEVELS_HZ.len()];
        for path in self.entries.keys() {
            levels[self.level_of(path)].push(path.clone());
        }
        // **Every** requested path has a level, even one we never saw: otherwise
        // it is asked for and never streamed. Unknown goes to the fastest level
        // (the same answer as `measured_level` for an unseen path).
        for path in requested {
            if !self.entries.contains_key(path) && !levels[0].contains(path) {
                levels[0].push(path.clone());
            }
        }
        for level in &mut levels {
            level.sort();
        }
        Classes {
            levels,
            requested: requested.to_vec(),
        }
    }

    /// The most dynamic properties, for the log ("what the channel carries").
    pub fn top(&self, n: usize) -> Vec<(String, f64, f64)> {
        let mut rows: Vec<(String, f64, f64)> = self
            .entries
            .iter()
            .map(|(path, e)| (path.clone(), e.speed / e.magnitude.max(1e-3), e.changed))
            .collect();
        rows.sort_by(|a, b| b.1.total_cmp(&a.1));
        rows.truncate(n);
        rows
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(table: &mut RateTable, path: &str, values: &[f64], hz: f64) {
        let dt = 1.0 / hz;
        for value in values {
            table.update(path, *value, dt);
        }
    }

    #[test]
    fn a_split_learned_for_another_request_is_stale() {
        let asked = vec![
            "propulsion/engine/n1".to_string(),
            "systems/canopy/position".to_string(),
        ];
        let classes = Classes {
            levels: vec![
                asked.clone(),
                Vec::new(),
                vec!["systems/canopy/position".to_string()],
            ],
            requested: asked.clone(),
        };
        assert!(classes.covers(&asked));
        // One more path asked for (a script reading an indexed property, an
        // animation added later): the split was learned for another request.
        let mut more = asked.clone();
        more.push("propulsion/engine[0]/n2".to_string());
        assert!(!classes.covers(&more));
        // …and so is a request that dropped one.
        assert!(!classes.covers(&asked[..1]));
    }

    #[test]
    fn a_fast_needle_gets_the_fastest_levels() {
        let mut table = RateTable::new(0.02);
        // A needle sweeping 0..90 deg in one second at 256 Hz: half its range per
        // second is level 1, a full sweep is faster still.
        let values: Vec<f64> = (0..256).map(|i| i as f64 * 90.0 / 256.0).collect();
        feed(&mut table, "attitude/indicated-pitch-deg", &values, 256.0);
        let level = table.level_of("attitude/indicated-pitch-deg");
        assert!(level <= 2, "expected a fast level, got {level}");
    }

    #[test]
    fn flight_data_lands_in_the_middle_of_the_spectrum() {
        let mut table = RateTable::new(0.02);
        // Airspeed climbing 10 kt/s from 250 kt = 4% of itself per second.
        let values: Vec<f64> = (0..256).map(|i| 250.0 + 10.0 * i as f64 / 256.0).collect();
        feed(&mut table, "velocities/airspeed-kt", &values, 256.0);
        // 4% of itself per second: the measured level is around 48-96 Hz, and the
        // name-based floor (level 3 = 96 Hz) is a limit, not a target.
        let level = table.level_of("velocities/airspeed-kt");
        assert!(
            (3..=6).contains(&level),
            "expected the flight-data band, got {level}"
        );
    }

    #[test]
    fn a_full_tank_is_at_the_slowest_level() {
        let mut table = RateTable::new(0.02);
        let values: Vec<f64> = (0..512).map(|i| 500.0 - i as f64 / 256.0).collect();
        feed(
            &mut table,
            "propulsion/tank[0]/contents-lbs",
            &values,
            256.0,
        );
        assert_eq!(
            table.level_of("propulsion/tank[0]/contents-lbs"),
            LEVELS_HZ.len() - 1
        );
    }

    #[test]
    fn a_switch_is_medium_after_its_edge_then_slow() {
        let path = "systems/manual-switches/cockpit/sw-bus0-bus1-battery";
        let mut table = RateTable::new(0.02);
        feed(&mut table, path, &vec![0.0; 600], 256.0);
        feed(&mut table, path, &vec![1.0; 60], 256.0);
        // Right after the edge it is "recently changed": 48 Hz, so a second flip
        // would be served within a frame.
        assert_eq!(table.level_of(path), level_for_speed(0.05));
        // A second of stillness and it drops to the slowest level: the stream is
        // not the path a click uses anyway (a click writes and reads back).
        feed(&mut table, path, &vec![1.0; 256], 256.0);
        assert_eq!(table.level_of(path), LEVELS_HZ.len() - 1);
    }

    #[test]
    fn the_floor_protects_moving_data_on_a_parked_aircraft() {
        // Nothing moves while parked: the measurement says "slowest" for
        // everything, the name-based floor keeps surfaces and flight data where
        // they belong.
        let mut table = RateTable::new(0.02);
        let flat: Vec<f64> = vec![0.0; 64];
        for path in [
            "fcs/left-aileron-pos-deg",
            "propulsion/engine[0]/n1",
            "attitude/indicated-pitch-deg",
            "systems/manual-switches/cockpit/sw-bus0-bus1-battery",
        ] {
            feed(&mut table, path, &flat, 256.0);
        }
        assert_eq!(table.level_of("fcs/left-aileron-pos-deg"), 0);
        assert_eq!(table.level_of("propulsion/engine[0]/n1"), 0);
        assert_eq!(table.level_of("attitude/indicated-pitch-deg"), 3);
        assert_eq!(
            table.level_of("systems/manual-switches/cockpit/sw-bus0-bus1-battery"),
            LEVELS_HZ.len() - 1
        );
    }

    #[test]
    fn the_cache_round_trips_and_stales_are_rejected() {
        let mut classes = Classes {
            levels: vec![Vec::new(); LEVELS_HZ.len()],
            requested: vec!["a/b".into(), "c/d".into()],
        };
        classes.levels[0] = vec!["a/b".into()];
        classes.levels[5] = vec!["c/d".into(), "e/f".into()];
        classes.levels[9] = vec!["g/h".into()];
        let back = Classes::from_json(&classes.to_json()).expect("cache");
        assert_eq!(back.total(), 4);
        assert_eq!(back.level_of("c/d"), Some((5, LEVELS_HZ[5])));
        // The three-class cache of C107 is not understood: treated as absent.
        let old = r#"{"fast":["a/b"],"medium":["c/d"],"slow":[]}"#;
        assert!(Classes::from_json(old).is_none());
    }

    #[test]
    fn ten_levels_share_the_spectrum() {
        assert_eq!(LEVELS_HZ.len(), 10);
        // Strictly decreasing rates, so a level always means "slower".
        for pair in LEVELS_HZ.windows(2) {
            assert!(pair[0] > pair[1], "{:?}", pair);
        }
        let classes = Classes {
            levels: (0..10).map(|i| vec![format!("p/{i}")]).collect(),
            requested: Vec::new(),
        };
        let streams = classes.streams(5513, 256);
        assert_eq!(streams.len(), 10);
        assert_eq!(streams[0].rate_hz, 256);
        assert_eq!(streams[9].rate_hz, 8);
        assert_eq!(streams[9].port, 5522);
        // Scaling: `--fdm-rate 128` halves every level.
        let half = classes.streams(5513, 128);
        assert_eq!(half[0].rate_hz, 128);
        assert_eq!(half[5].rate_hz, 24);
    }

    #[test]
    fn missing_paths_stay_fast() {
        let table = RateTable::new(0.02);
        assert_eq!(table.level_of("never/seen"), 0);
    }
}

#[cfg(test)]
mod unstreamed_tests {
    use super::*;

    #[test]
    fn a_requested_path_without_samples_still_gets_a_level() {
        // Measured on the G91 (C169): 484 paths asked for, 459 in the levels —
        // `controls/engines/engine/throttle` was in `requested` and in **no**
        // level, so it was never streamed and the glue had nothing to copy.
        let mut table = RateTable::new(1.0 / 256.0);
        table.update("position/h-sl-ft", 1000.0, 0.01);
        let requested = vec![
            "position/h-sl-ft".to_string(),
            "controls/engines/engine/throttle".to_string(),
        ];
        let classes = table.classes_with(&requested);
        assert!(
            classes
                .level_of("controls/engines/engine/throttle")
                .is_some(),
            "un percorso richiesto deve avere un livello"
        );
        assert_eq!(classes.total(), 2);
        // The fastest level, so nothing goes stale while it is unseen.
        assert_eq!(
            classes
                .level_of("controls/engines/engine/throttle")
                .unwrap()
                .0,
            0
        );
        // A cache that carries a path in `requested` but in no level is not
        // covering the request: it has to be learned again.
        let mut stale = classes.clone();
        stale.levels[0].retain(|p| p != "controls/engines/engine/throttle");
        assert!(!stale.covers(&requested), "richiesto ma non in un livello");
        assert!(classes.covers(&requested));
    }
}

//! `/instrumentation/*`: what FlightGear's instrument classes publish.
//!
//! Aircraft data reads these: the G91's gauges animate from
//! `/instrumentation/altimeter/indicated-altitude-ft` and
//! `/instrumentation/clock/indicated-sec`, and its Nasal reads
//! `/instrumentation/attitude-indicator/{caged-flag,spin}` and
//! `/instrumentation/heading-indicator/offset-deg`. Without them the scripts got
//! `nil` and died (C144, C145).
//!
//! Implemented here, from the FDM state the renderer already has:
//!
//! - **gyros** with FlightGear's own model (`src/Instrumentation/gyro.cxx`):
//!   spin 0..1, spun up in 4 s, decaying over 180 s, powered by
//!   `/systems/vacuum/suction-inhg` (FG's default) or — for aircraft that model
//!   electricity instead, like this one — by their own bus voltage;
//! - the read-outs of altitude, speed, vertical speed and clock.
//!
//! **Radios (nav/comm/adf/tacan/transponder) are not**: in FG they come from the
//! navigation database and the radio stack, a subsystem of its own, while this
//! aircraft simulates its radio state inside JSBSim.

use fg_props::Tree;

/// Standard sea-level pressure, inHg (FG's default altimeter setting).
const STD_PRESSURE_INHG: f64 = 29.92;

/// FG's `Gyro` (`src/Instrumentation/gyro.cxx`).
///
/// Defaults are FG's: `gyro/spin-up-sec` 4, `spin-down-sec` 180,
/// `minimum-vacuum` 4.5 inHg; the heading indicator divides the suction by 5.
#[derive(Clone, Copy, Debug)]
pub struct Gyro {
    spin_norm: f64,
    spin_up: f64,
    spin_down: f64,
    /// Where the power comes from, for the log (`None` = nothing found).
    pub source: Option<&'static str>,
}

impl Default for Gyro {
    fn default() -> Self {
        Self {
            spin_norm: 0.0,
            spin_up: 4.0,
            spin_down: 180.0,
            source: None,
        }
    }
}

impl Gyro {
    /// `Gyro::update`: decay every second, power adds up to the available level,
    /// an unserviceable gyro stops at once.
    pub fn update(&mut self, power_norm: f64, serviceable: bool, dt: f64) {
        if dt <= 0.0 {
            return;
        }
        let decay = dt / self.spin_down;
        self.spin_norm -= decay;
        if serviceable {
            let step = decay + (1.0 / self.spin_up) * power_norm * dt;
            if self.spin_norm + step <= power_norm {
                self.spin_norm += step;
            }
        } else {
            self.spin_norm = 0.0;
        }
        self.spin_norm = self.spin_norm.clamp(0.0, 1.0);
    }

    pub fn spin(&self) -> f64 {
        self.spin_norm
    }

    /// FG's `AttitudeIndicator::limits/spin-thresh` (0.8): below it the gyro is
    /// caged and the erection flag is up.
    pub fn caged(&self) -> bool {
        self.spin_norm < 0.8
    }
}

/// Power available to the gyros, from data the aircraft already provides.
///
/// FG ties both indicators to `/systems/vacuum/suction-inhg` (night: no vacuum,
/// no gyro). An aircraft that models electricity instead — the G91 has
/// `systems/electric/bus[n]/V` in its JSBSim systems — is powered from its
/// busses, with a documented threshold (10 V: below it nothing in the cockpit is
/// alive). `None` means the tree has neither, and the instruments stay caged.
fn gyro_power(tree: &Tree) -> (f64, Option<&'static str>) {
    if let Some(suction) = tree.get("/systems/vacuum/suction-inhg")
        && suction.as_f64() > 0.0
    {
        return (
            (suction.as_f64() / 4.5).clamp(0.0, 1.0),
            Some("/systems/vacuum/suction-inhg"),
        );
    }
    let volts = (0..3)
        .map(|i| {
            // In FlightGear's tree `/fdm/jsbsim` is an alias of the root, so a
            // JSBSim `systems/electric/bus[n]/V` and `/systems/electric/…` are
            // the *same* node. The scene's property map is flat and the FDM
            // bridge publishes the `/fdm/jsbsim/…` spelling, so both have to be
            // asked for: the generator's bus was there while the gyros stayed
            // caged (C155).
            let fdm = tree.get_number(&format!("/fdm/jsbsim/systems/electric/bus[{i}]/V"), 0.0);
            let root = tree.get_number(&format!("/systems/electric/bus[{i}]/V"), 0.0);
            fdm.max(root)
        })
        .fold(0.0_f64, f64::max);
    if volts > 10.0 {
        return (
            (volts / 28.0).clamp(0.0, 1.0),
            Some("/systems/electric/bus[n]/V"),
        );
    }
    if tree.get_bool("/systems/electrical/serviceable", false) {
        return (1.0, Some("/systems/electrical/serviceable"));
    }
    (0.0, None)
}

/// One set of instruments. The gyros carry state between frames, the rest is a
/// read-out of the FDM.
#[derive(Clone, Copy, Debug, Default)]
pub struct Instruments {
    pub attitude: Gyro,
    pub heading: Gyro,
    /// Last power level seen, for the log.
    power: f64,
}

impl Instruments {
    /// Advance the gyros by `dt` and return the instrument properties.
    pub fn update(&mut self, tree: &Tree, clock_sec: f64, dt: f64) -> Vec<(&'static str, f64)> {
        let (power, source) = gyro_power(tree);
        self.attitude.source = source;
        self.heading.source = source;
        self.power = power;
        // Un giroscopio senza alimentazione è caged: è FG, ed è quello che gli
        // aerei disegnano con la bandiera.
        self.attitude.update(power, true, dt);
        self.heading.update(power, true, dt);
        self.props(tree, clock_sec)
    }

    /// The properties of one instant (`FGInstrument`s' branch names).
    pub fn props(&self, tree: &Tree, clock_sec: f64) -> Vec<(&'static str, f64)> {
        let num = |path: &str| tree.get_number(path, 0.0);
        let altitude_ft = num("/position/altitude-ft");
        let heading = num("/orientation/heading-deg").rem_euclid(360.0);
        let pitch = num("/orientation/pitch-deg");
        let roll = num("/orientation/roll-deg");
        let vcas = num("/velocities/vc-kts");
        // JSBSim's own `velocities/mach` is published under `/fdm/jsbsim/…` in
        // the stand-alone bridge; FG's mirror also has that spelling. Fall back
        // to the FG-side node for a tree that only carries that one.
        let fdm_mach = tree.get_number("/fdm/jsbsim/velocities/mach", f64::NAN);
        let mach = if fdm_mach.is_finite() {
            fdm_mach
        } else {
            num("/velocities/mach")
        };
        let climb = num("/velocities/vertical-speed-fps");
        // `AttitudeIndicator::update`: responsiveness = spin^6, so a gyro that is
        // not up to speed shows less than the real attitude, and none when caged.
        let attitude_spin = self.attitude.spin();
        let responsiveness = attitude_spin.powi(6);
        let heading_spin = self.heading.spin();
        let heading_responsiveness = heading_spin.powi(6);
        let seconds = clock_sec.rem_euclid(60.0);
        let minutes = (clock_sec / 60.0).rem_euclid(60.0).floor();
        let hours = (clock_sec / 3600.0).rem_euclid(24.0).floor();
        vec![
            (
                "/instrumentation/attitude-indicator/indicated-pitch-deg",
                pitch * responsiveness,
            ),
            (
                "/instrumentation/attitude-indicator/indicated-roll-deg",
                roll * responsiveness,
            ),
            (
                "/instrumentation/attitude-indicator/caged-flag",
                if self.attitude.caged() { 1.0 } else { 0.0 },
            ),
            ("/instrumentation/attitude-indicator/spin", attitude_spin),
            (
                "/instrumentation/attitude-indicator/serviceable",
                f64::from(self.attitude.source.is_some()),
            ),
            (
                "/instrumentation/heading-indicator/indicated-heading-deg",
                heading * heading_responsiveness,
            ),
            ("/instrumentation/heading-indicator/offset-deg", 0.0),
            ("/instrumentation/heading-indicator/spin", heading_spin),
            (
                "/instrumentation/heading-indicator/serviceable",
                f64::from(self.heading.source.is_some()),
            ),
            // Altimeter: indicated = pressure altitude at the standard setting.
            (
                "/instrumentation/altimeter/indicated-altitude-ft",
                altitude_ft,
            ),
            ("/instrumentation/altimeter/pressure-alt-ft", altitude_ft),
            ("/instrumentation/altimeter/setting-inhg", STD_PRESSURE_INHG),
            ("/instrumentation/altimeter/serviceable", 1.0),
            (
                "/instrumentation/airspeed-indicator/indicated-speed-kt",
                vcas,
            ),
            // The G91's AVU-8-B Mach needle (JSBSim system) reads this node.
            ("/instrumentation/airspeed-indicator/indicated-mach", mach),
            ("/instrumentation/airspeed-indicator/serviceable", 1.0),
            (
                "/instrumentation/vertical-speed-indicator/indicated-speed-fpm",
                climb * 60.0,
            ),
            ("/instrumentation/vertical-speed-indicator/serviceable", 1.0),
            ("/instrumentation/clock/indicated-sec", seconds),
            ("/instrumentation/clock/indicated-min", minutes),
            ("/instrumentation/clock/indicated-hour", hours),
            ("/instrumentation/clock/serviceable", 1.0),
        ]
    }

    /// True when the gyros have no power source at all (worth one log line).
    pub fn unpowered(&self) -> bool {
        self.power <= 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(fields: &[(&str, f64)]) -> Tree {
        let mut tree = Tree::new();
        for (path, value) in fields {
            tree.set(path, fg_props::PropValue::Float(*value));
        }
        tree
    }

    fn parked() -> Tree {
        tree(&[
            ("/position/altitude-ft", 1917.65),
            ("/orientation/heading-deg", 80.0),
            ("/orientation/pitch-deg", 5.0),
            ("/orientation/roll-deg", -3.0),
            ("/velocities/vc-kts", 120.0),
            ("/velocities/mach", 0.19),
            ("/velocities/vertical-speed-fps", 10.0),
            ("/systems/electric/bus[0]/V", 28.0),
        ])
    }

    /// Nel test serve un valore per proprietà: piccolo aiuto.
    fn get(props: &[(&'static str, f64)], path: &str) -> f64 {
        props
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, v)| *v)
            .unwrap_or_else(|| panic!("{path}"))
    }

    #[test]
    fn the_gyros_spin_up_with_power_and_the_flag_drops() {
        let tree = parked();
        let mut instruments = Instruments::default();
        // Senza alimentazione (bus a 0 V) resta caged.
        let dark = tree_with(&tree, "/systems/electric/bus[0]/V", 0.0);
        let props = instruments.update(&dark, 0.0, 0.1);
        assert_eq!(
            get(&props, "/instrumentation/attitude-indicator/caged-flag"),
            1.0
        );
        assert_eq!(get(&props, "/instrumentation/attitude-indicator/spin"), 0.0);
        // Con i 28 V il giroscopio sale in ~4 s e la bandiera scende (60 Hz,
        // come il loop del viewer: con passi più grossi il tetto `spin + step <=
        // power_norm` di FG lascia lo spin appena sotto 1, com'è giusto).
        for _ in 0..360 {
            instruments.update(&tree, 0.0, 1.0 / 60.0);
        }
        let props = instruments.props(&tree, 0.0);
        let spin = get(&props, "/instrumentation/attitude-indicator/spin");
        assert!(spin > 0.99, "spin {spin} dopo 6 s con alimentazione");
        assert_eq!(
            get(&props, "/instrumentation/attitude-indicator/caged-flag"),
            0.0
        );
        // L'indicazione segue l'assetto quando il giroscopio è su di giri.
        let pitch = get(
            &props,
            "/instrumentation/attitude-indicator/indicated-pitch-deg",
        );
        assert!((pitch - 5.0).abs() < 0.2, "pitch indicato {pitch}");
    }

    #[test]
    fn a_bus_published_under_the_fdm_spelling_powers_the_gyros() {
        // The FDM bridge publishes `systems/electric/bus[1]/V` as
        // `/fdm/jsbsim/systems/electric/bus[1]/V`: in FG the two spellings are the
        // same node (the alias), here only this one reaches the scene (C155).
        let tree = tree_with(
            &tree(&[("/orientation/pitch-deg", 5.0)]),
            "/fdm/jsbsim/systems/electric/bus[1]/V",
            25.4,
        );
        let mut instruments = Instruments::default();
        for _ in 0..360 {
            instruments.update(&tree, 0.0, 1.0 / 60.0);
        }
        assert!(
            !instruments.unpowered(),
            "il bus dell'FDM alimenta i giroscopi"
        );
    }

    #[test]
    fn a_caged_gyro_indicates_nothing_and_the_flag_stays() {
        let tree = tree_with(&parked(), "/systems/electric/bus[0]/V", 0.0);
        let mut instruments = Instruments::default();
        let props = instruments.update(&tree, 0.0, 2.0);
        assert_eq!(
            get(&props, "/instrumentation/attitude-indicator/caged-flag"),
            1.0
        );
        assert_eq!(
            get(
                &props,
                "/instrumentation/attitude-indicator/indicated-roll-deg"
            ),
            0.0,
            "senza giroscopio la roll indicata è zero (erezione)"
        );
        assert!(instruments.unpowered());
    }

    fn tree_with(base: &Tree, path: &str, value: f64) -> Tree {
        let mut tree = base.clone();
        tree.set(path, fg_props::PropValue::Float(value));
        tree
    }

    #[test]
    fn the_altimeter_reads_feet_and_the_clock_follows_the_time_of_day() {
        let props = Instruments::default().props(&parked(), 13.0 * 3600.0 + 45.0 * 60.0 + 30.0);
        assert!(
            (get(&props, "/instrumentation/altimeter/indicated-altitude-ft") - 1917.65).abs() < 0.1
        );
        assert_eq!(
            get(&props, "/instrumentation/altimeter/setting-inhg"),
            29.92
        );
        assert_eq!(get(&props, "/instrumentation/clock/indicated-hour"), 13.0);
        assert_eq!(get(&props, "/instrumentation/clock/indicated-min"), 45.0);
        assert_eq!(get(&props, "/instrumentation/clock/indicated-sec"), 30.0);
        assert_eq!(
            get(
                &props,
                "/instrumentation/airspeed-indicator/indicated-speed-kt"
            ),
            120.0
        );
        assert_eq!(
            get(&props, "/instrumentation/airspeed-indicator/indicated-mach"),
            0.19
        );
        assert_eq!(
            get(
                &props,
                "/instrumentation/vertical-speed-indicator/indicated-speed-fpm"
            ),
            600.0
        );
    }
}

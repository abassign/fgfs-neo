//! User-tunable airport-light settings (C236): beam angles/floors per light
//! class and distance reduction.
//!
//! The values mirror the launcher's `airport-lights.json` (and the live
//! properties `/sim/rendering/airport-lights/*`); the viewer reads them every
//! frame and hands them to [`super::AirportLights::poses_with_settings`].
//!
//! Regulation reference: ICAO Annex 14 / FAA light intensity distributions are
//! angular (a main beam around the horizontal plane plus an azimuth sector for
//! directional lights such as PAPI/VASI), with a reduced intensity at high
//! elevation angles so the lights stay faintly visible from above (the local
//! luminosity floor).

/// Light family sharing the same angular intensity distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightClass {
    /// Runway edge, threshold, runway-end, centerline and touchdown-zone.
    Runway,
    /// Approach centerline/crossbars and sequenced flashers.
    Approach,
    /// PAPI and VASI boxes (directional: azimuth sector toward the approach).
    Papi,
    /// Runway end identifier lights.
    Reil,
    /// Runway guard (wig-wag) lights.
    WigWag,
    /// Helipad perimeter lights.
    Helipad,
}

impl LightClass {
    pub fn key(self) -> &'static str {
        match self {
            LightClass::Runway => "runway",
            LightClass::Approach => "approach",
            LightClass::Papi => "papi",
            LightClass::Reil => "reil",
            LightClass::WigWag => "wigwag",
            LightClass::Helipad => "helipad",
        }
    }
}

/// One row of the user-editable angle table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AngleRule {
    /// Elevation half-angle of the main beam (degrees): full intensity up to
    /// this elevation above the light's horizontal plane, then a smooth fade
    /// to `floor` over another half `beam_deg` span (a crisp regulatory beam
    /// edge: from above the lights drop to their local floor).
    pub beam_deg: f32,
    /// Horizontal coverage half-angle (degrees): 180 = omnidirectional;
    /// PAPI/VASI use e.g. 10° toward the approach.
    pub azimuth_deg: f32,
    /// Local luminosity floor (0..1): light seen from above/outside the beam
    /// (regulatory high-angle intensity plus the faint local visibility).
    pub floor: f32,
}

/// The full editable table (one row per [`LightClass`]).
#[derive(Clone, Debug, PartialEq)]
pub struct LightAngles {
    pub runway: AngleRule,
    pub approach: AngleRule,
    pub papi: AngleRule,
    pub reil: AngleRule,
    pub wig_wag: AngleRule,
    pub helipad: AngleRule,
}

impl Default for LightAngles {
    fn default() -> Self {
        Self {
            runway: AngleRule {
                beam_deg: 10.0,
                azimuth_deg: 180.0,
                floor: 0.12,
            },
            approach: AngleRule {
                beam_deg: 8.0,
                azimuth_deg: 180.0,
                floor: 0.08,
            },
            papi: AngleRule {
                beam_deg: 10.0,
                azimuth_deg: 10.0,
                floor: 0.05,
            },
            reil: AngleRule {
                beam_deg: 10.0,
                azimuth_deg: 180.0,
                floor: 0.06,
            },
            wig_wag: AngleRule {
                beam_deg: 10.0,
                azimuth_deg: 180.0,
                floor: 0.06,
            },
            helipad: AngleRule {
                beam_deg: 18.0,
                azimuth_deg: 180.0,
                floor: 0.12,
            },
        }
    }
}

impl LightAngles {
    pub fn rule(&self, class: LightClass) -> AngleRule {
        match class {
            LightClass::Runway => self.runway,
            LightClass::Approach => self.approach,
            LightClass::Papi => self.papi,
            LightClass::Reil => self.reil,
            LightClass::WigWag => self.wig_wag,
            LightClass::Helipad => self.helipad,
        }
    }
}

/// Default distance-reduction coefficient (per km, quadratic):
/// `factor = 1 / (1 + (coefficient * distance_km)²)`.
pub const DEFAULT_DISTANCE_REDUCTION: f32 = 0.45;

/// Distance reduction factor from the coefficient and distance in metres.
pub fn distance_factor(coefficient: f32, distance_m: f32) -> f32 {
    let km = distance_m / 1000.0;
    let k = coefficient.max(0.0) * km;
    1.0 / (1.0 + k * k)
}

/// Angular intensity factor for an elevation and a horizontal offset angle,
/// both in degrees from the beam axis.
pub fn angle_factor(elevation_deg: f32, azimuth_deg: f32, rule: &AngleRule) -> f32 {
    let floor = rule.floor.clamp(0.0, 1.0);
    let beam = rule.beam_deg.max(1.0);
    let vertical = {
        let a = elevation_deg.abs();
        if a <= beam {
            1.0
        } else {
            let t = ((a - beam) / (beam * 0.5)).clamp(0.0, 1.0);
            let s = t * t * (3.0 - 2.0 * t);
            1.0 - (1.0 - floor) * s
        }
    };
    let horizontal = if rule.azimuth_deg >= 180.0 {
        1.0
    } else {
        let az = rule.azimuth_deg.max(1.0);
        if azimuth_deg <= az {
            1.0
        } else {
            let t = ((azimuth_deg - az) / (az * 0.5)).clamp(0.0, 1.0);
            let s = t * t * (3.0 - 2.0 * t);
            1.0 - (1.0 - floor) * s
        }
    };
    vertical * horizontal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intensity_follows_the_beam_angles_and_keeps_the_floor_from_above() {
        let r = AngleRule {
            beam_deg: 15.0,
            azimuth_deg: 10.0,
            floor: 0.15,
        };
        assert_eq!(angle_factor(5.0, 0.0, &r), 1.0, "dentro il fascio");
        assert!(
            (angle_factor(0.0, 20.0, &r) - 0.15).abs() < 1e-5,
            "fuori azimuth"
        );
        let high = angle_factor(80.0, 0.0, &r);
        assert!(
            (high - 0.15).abs() < 1e-6,
            "dall'alto resta il pavimento locale: {high}"
        );
        assert!(angle_factor(15.0, 0.0, &r) > angle_factor(25.0, 0.0, &r));
    }

    #[test]
    fn distance_reduction_falls_off_with_distance() {
        assert_eq!(distance_factor(0.0, 5000.0), 1.0);
        assert_eq!(distance_factor(0.45, 0.0), 1.0);
        let near = distance_factor(0.45, 1000.0);
        let far = distance_factor(0.45, 5000.0);
        assert!(near < 1.0 && far < near / 2.0, "{near} {far}");
    }
}

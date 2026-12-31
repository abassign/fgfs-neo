//! # Mechanism: the launcher's scene presets (LOWI 08/26, apron)
//!
//! Contract: a fixed list of `id`, display name and geodetic pose the page
//! fills into the scene fields; coordinates are the ones FlightGear uses for
//! the LOWI runway thresholds (the benches of docs/interaction.md).

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
    pub hdg: f64,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "lowi08",
        name: "LOWI 08 (Innsbruck)",
        lat: 47.258_827_8,
        lon: 11.330_914,
        alt: 584.5,
        hdg: 80.0,
    },
    Preset {
        id: "lowi26",
        name: "LOWI 26 (Innsbruck)",
        lat: 47.261_623_8,
        lon: 11.357_02,
        // Runway 26 threshold, drawn terrain (measured: 575.65 m) + gear height.
        alt: 577.1,
        hdg: 260.0,
    },
    Preset {
        id: "lowi_apron",
        name: "LOWI apron",
        lat: 47.2575,
        lon: 11.3445,
        // Apron elevation on the drawn terrain (measured: 579.71 m) + gear height.
        alt: 581.2,
        hdg: 80.0,
    },
];

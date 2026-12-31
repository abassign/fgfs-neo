//! Airport, runway, PAPI and helipad types of the navigation database (C169,
//! C232, C233). Split out of `lib.rs` to stay under the 700-line budget.

/// One runway end as the Nasal ghosts expose it (`runwayGhostGetMember`).
#[derive(Clone, Debug, PartialEq)]
pub struct Runway {
    /// The runway number as apt.dat writes it (`08`, `26`, `17L`).
    pub id: String,
    /// Landing threshold (or runway end) position, degrees.
    pub lat: f64,
    pub lon: f64,
    /// True heading at that end, degrees.
    pub heading_deg: f64,
    /// Full runway length, metres (`FGRunway::lengthM`).
    pub length_m: f64,
    /// Runway width, metres.
    pub width_m: f64,
    /// Displaced threshold at this end, metres (`displ_thresh`).
    pub displaced_m: f64,
    /// Stopway length at this end, metres.
    pub stopway_m: f64,
    /// `apt.dat` surface code.
    pub surface: u8,
    /// Marking code (`apt.dat` row 100): 0 none, 1 visual, 2 non-precision, …
    pub markings: u8,
    /// Centerline lights type (0 = none, 1 = white, 2 = red/white).
    pub center_lights: u8,
    /// Edge light intensity (0 = none, 1 low, 2 medium, 3 high).
    pub edge_lights: u8,
    /// Auto distance remaining signs (0..3).
    pub auto_distance_remaining: u8,
    /// Approach lighting system code (X-Plane apt.dat row 100 field 14/23).
    pub approach_lights: u8,
    /// Touchdown zone lights (0 = none, 1 = present).
    pub tdz_lights: u8,
    /// Runway end identifier lights (0 = none, 1 = present).
    pub reil: u8,
}

/// One helipad (`apt.dat` row 102, C233): real pad size in metres and its
/// edge-lighting flag.
#[derive(Clone, Debug, PartialEq)]
pub struct Helipad {
    pub id: String,
    pub lat: f64,
    pub lon: f64,
    pub heading_deg: f64,
    pub length_m: f64,
    pub width_m: f64,
    pub surface: u8,
    pub markings: u8,
    pub shoulder: u8,
    pub edge_lights: u8,
}

/// One PAPI/VASI row (`apt.dat` row 21): the reference point of a light array.
#[derive(Clone, Debug, PartialEq)]
pub struct Papi {
    pub lat: f64,
    pub lon: f64,
    /// Direction the light array looks down (approach heading), degrees.
    pub heading_deg: f64,
    /// Glide path angle, degrees.
    pub glide_deg: f64,
    /// Runway identifier the row refers to (`08`, `26`, …), when present.
    pub runway: String,
    /// `PAPI-4L`, `PAPI-4R`, `VASI`, `WIG-WAG`, … as written in the file.
    pub kind: String,
    /// Numeric type code of `apt.dat` row 21 (2 = PAPI left, 3 = PAPI right,
    /// 1 = VASI, 6 = wig-wag).
    pub code: u8,
}

/// What the airport row said it is (`apt.dat` row code 1/16/17). FG's
/// `fptypeFromRobinType` and the `airportinfo("airport"|"seaport"|"heliport")`
/// filter are built on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Airport,
    SeaplaneBase,
    Heliport,
}

impl Kind {
    /// FG's `TypeRunwayFilter::fromTypeString`: `"airport"`, `"seaport"`,
    /// `"heliport"`. `None` = the string is not a type (FG then treats it as an
    /// identifier).
    pub fn from_type_string(s: &str) -> Option<Kind> {
        match s {
            "airport" => Some(Kind::Airport),
            "seaport" => Some(Kind::SeaplaneBase),
            "heliport" => Some(Kind::Heliport),
            _ => None,
        }
    }

    pub(crate) fn from_row(row: u32) -> Kind {
        match row {
            16 => Kind::SeaplaneBase,
            17 => Kind::Heliport,
            _ => Kind::Airport,
        }
    }
}

/// One airport (`airportGhostGetMember`).
#[derive(Clone, Debug, PartialEq)]
pub struct Airport {
    /// apt.dat's airport identifier (often an ICAO, not always).
    pub id: String,
    pub name: String,
    /// Mean of the runway endpoints, degrees (`finishAirport`).
    pub lat: f64,
    pub lon: f64,
    /// Metres: FG stores feet and the ghost converts (`getElevation() * FT_TO_M`).
    pub elevation_m: f64,
    pub kind: Kind,
    pub runways: Vec<Runway>,
    /// PAPI/VASI rows (`apt.dat` row 21) attached to this airport (C232).
    pub papis: Vec<Papi>,
    /// Helipads (`apt.dat` row 102, C233).
    pub helipads: Vec<Helipad>,
}

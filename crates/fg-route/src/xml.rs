//! # Mechanism: the `<flightplan>` XML file (version 2)
//!
//! FlightGear saves a plan with `FlightPlan::saveToProperties` and reads it with
//! `loadVersion2XMLRoute` (`src/Navaids/FlightPlan.cxx`). The file is a plain
//! property list: the header (`flight-rules`, `callsign`, `departure/*`, …), the
//! cruise data, and one `<wp>` node per leg with **the fields of its own
//! waypoint type** (`Waypt::writeToProperties` and the subclass overrides in
//! `waypoint.cxx`).
//!
//! Contract:
//! - the element and property names are FG's, exactly (`alt-restrict`,
//!   `flight-level`, `right-handed`, `icao`, …): a file FG wrote must load here
//!   and a file written here must load in FG;
//! - a leg's `<type>` decides which fields are meaningful — a runway is
//!   `ident` + `icao`, a navaid also `lon`/`lat` (FG writes them to disambiguate
//!   duplicated identifiers), a `via` is `airway` + `level` + `to`, a
//!   discontinuity has nothing but its type;
//! - the altitude/speed restriction keeps its unit through the file
//!   (`altitude-ft` / `altitude-m` / `flight-level`, `speed` / `speed-mach` /
//!   `speed-kph`), because FG writes exactly the field of the unit it has;
//! - both the FG layout (children of `<PropertyList>`, which is what
//!   `writeProperties` produces) and a `<PropertyList><flightplan>` wrapper are
//!   accepted; a file with an unsupported `version` is an **error**, not a
//!   half-loaded plan (FG refuses it too);
//! - a waypoint whose fields are missing/inconsistent is skipped with a warning,
//!   like FG's `Waypt::createFromProperties` falling back, and the rest of the
//!   plan still loads.
//!
//! FG reference: `FlightPlan.cxx` 774-900 (save), 1172-1300 (load),
//! `route.cxx` 400-560 and `waypoint.cxx` (per-type fields).
//!
//! Verified by: `tests::a_plan_round_trips_through_flightgears_xml`.

use fg_navdata::{NavData, Positioned};

use crate::names::xml as tags;
use crate::parse::RouteParse;
use crate::plan::{FlightPlan, FlightRules, FlightType};
use crate::restrictions::{RouteRestriction, RouteUnits, convert_altitude_units};
use crate::waypoint::{
    WPT_APPROACH, WPT_ARRIVAL, WPT_DEPARTURE, WPT_GENERATED, WPT_MISS, WPT_OVERFLIGHT, Waypoint,
    WaypointKind,
};

impl FlightPlan {
    /// FG's `FlightPlan::load(std::istream&)`: the version-2 XML.
    pub fn load_xml(&mut self, text: &str) -> Result<(), RouteParse> {
        let doc = roxmltree::Document::parse(text)
            .map_err(|e| RouteParse::new(format!("flight plan XML: {e}")))?;
        let root = doc.root_element();
        // FG writes the header directly under `<PropertyList>`; a
        // `<PropertyList><flightplan>` wrapper (what a hand-written file often
        // looks like) is accepted too.
        let plan = if root.tag_name().name() == tags::PLAN {
            root
        } else {
            child(root, tags::PLAN).unwrap_or(root)
        };
        let version = child_text(plan, "version")
            .and_then(|v| v.trim().parse::<i32>().ok())
            .unwrap_or(1);
        if version != 2 {
            return Err(RouteParse::new(format!(
                "unsupported XML route version {version}"
            )));
        }
        // Parse into a scratch plan so a bad file leaves the current one intact.
        let nav = self.nav.clone();
        let mut loaded = FlightPlan::with_route_flag(nav, self.is_route());
        loaded.read_header(plan)?;
        loaded.read_legs(plan)?;
        if !loaded.is_route() {
            loaded.expand_vias();
        }
        loaded.rebuild_leg_data();
        *self = loaded;
        Ok(())
    }

    fn read_header(&mut self, plan: roxmltree::Node) -> Result<(), RouteParse> {
        if let Some(v) = child_text(plan, "is-route") {
            if v.trim() == "true" && !self.is_route() {
                log::info!("loading XML marked with 'is-route' into a plan");
            }
        }
        self.set_flight_rules(FlightRules::from_code(
            child_text(plan, "flight-rules").unwrap_or("V"),
        ));
        self.set_flight_type(FlightType::from_code(
            child_text(plan, "flight-type").unwrap_or("X"),
        ));
        if let Some(v) = child_text(plan, "callsign") {
            self.set_callsign(v);
        }
        if let Some(v) = child_text(plan, "remarks") {
            self.set_remarks(v);
        }
        if let Some(v) = child_text(plan, "aircraft-type") {
            self.set_aircraft_type(v);
        }
        if let Some(v) = child_text(plan, "estimated-duration-minutes") {
            self.set_estimated_duration_minutes(v.trim().parse().unwrap_or(0));
        }
        if let Some(dep) = child(plan, tags::DEPARTURE) {
            if let Some(airport) = child_text(dep, "airport") {
                if let Ok(p) = self.airport_by_ident(airport) {
                    self.departure = Some(p);
                }
            }
            if let Some(rwy) = child_text(dep, "runway") {
                self.departure_runway = Some(rwy.to_string());
            }
            if let Some(sid) = child_text(dep, "sid") {
                let trans = child_text(dep, "sid_trans").map(str::to_string);
                self.set_sid(sid, trans.as_deref());
            }
        }
        if let Some(dst) = child(plan, tags::DESTINATION) {
            if let Some(airport) = child_text(dst, "airport") {
                if let Ok(p) = self.airport_by_ident(airport) {
                    self.destination = Some(p);
                }
            }
            if let Some(rwy) = child_text(dst, "runway") {
                self.destination_runway = Some(rwy.to_string());
            }
            if let Some(star) = child_text(dst, "star") {
                let trans = child_text(dst, "star_trans").map(str::to_string);
                self.set_star(star, trans.as_deref());
            }
            if let Some(app) = child_text(dst, "approach") {
                let trans = child_text(dst, "approach_trans").map(str::to_string);
                self.set_approach(app, trans.as_deref());
            }
        }
        if let Some(alt) = child_text(plan, "alternate") {
            if let Ok(p) = self.airport_by_ident(alt) {
                self.alternate = Some(p);
            }
        }
        if let Some(crs) = child(plan, tags::CRUISE) {
            if let Some(v) = child_text(crs, "flight-level") {
                self.set_cruise_flight_level(v.trim().parse().unwrap_or(0));
            } else if let Some(v) = child_text(crs, "altitude-ft") {
                self.set_cruise_altitude_ft(v.trim().parse().unwrap_or(0));
            } else if let Some(v) = child_text(crs, "altitude-m") {
                self.set_cruise_altitude_m(v.trim().parse().unwrap_or(0));
            }
            if let Some(v) = child_text(crs, "mach") {
                self.set_cruise_speed_mach(v.trim().parse().unwrap_or(0.0));
            } else if let Some(v) = child_text(crs, "knots") {
                self.set_cruise_speed_knots(v.trim().parse().unwrap_or(0));
            } else if let Some(v) = child_text(crs, "kph") {
                self.set_cruise_speed_kph(v.trim().parse().unwrap_or(0));
            }
        }
        Ok(())
    }

    fn read_legs(&mut self, plan: roxmltree::Node) -> Result<(), RouteParse> {
        let route = child(plan, tags::ROUTE)
            .ok_or_else(|| RouteParse::new("flight plan has no <route>"))?;
        let nodes: Vec<roxmltree::Node> = route
            .children()
            .filter(|n| n.is_element() && n.tag_name().name() == tags::WP)
            .collect();
        self.clear_legs();
        for node in nodes {
            let Some(wpt) = self.waypoint_from_xml(node) else {
                log::warn!("bad waypoint node: skipped");
                continue;
            };
            let index = self.insert_waypoint(-1, wpt);
            let hold_count = child_text(node, "hold-count")
                .and_then(|v| v.trim().parse::<i32>().ok())
                .unwrap_or(0);
            if hold_count > 0 {
                if let Some(leg) = self.leg_mut(index) {
                    leg.set_hold_count(hold_count);
                }
            }
        }
        Ok(())
    }

    fn waypoint_from_xml(&self, node: roxmltree::Node) -> Option<Waypoint> {
        let ty = child_text(node, "type")?;
        let wpt = match ty {
            "basic" | "hold" | "hdgToAlt" => {
                let ident = child_text(node, "ident").unwrap_or("");
                let lat = number(node, "lat");
                let lon = number(node, "lon");
                if ty == "hdgToAlt" {
                    let mut w = Waypoint::basic(ident, 0.0, 0.0);
                    w.pos = None;
                    w.kind = WaypointKind::HeadingToAltitude {
                        magnetic_heading_deg: number(node, "heading-deg").unwrap_or(0.0),
                    };
                    w
                } else if ty == "hold" {
                    let (lat, lon) = lat.zip(lon)?;
                    let mut w = Waypoint::basic(ident, lat, lon);
                    w.kind = WaypointKind::Hold {
                        inbound_radial_deg: number(node, "inbound-radial-deg").unwrap_or(0.0),
                        right_handed: child_text(node, "right-handed")
                            .map(|v| v.trim() == "true")
                            .unwrap_or(true),
                        is_distance: child_text(node, "is-distance")
                            .map(|v| v.trim() == "true")
                            .unwrap_or(false),
                        time_or_distance: number(node, "td").unwrap_or(0.0),
                    };
                    w
                } else {
                    let (lat, lon) = lat.zip(lon)?;
                    Waypoint::basic(ident, lat, lon)
                }
            }
            "navaid" | "offset-navaid" => {
                let ident = child_text(node, "ident")?;
                let lat = number(node, "lat");
                let lon = number(node, "lon");
                let nav = self.navdata()?;
                let positioned = self.resolve_navaid(nav, ident, lat, lon)?;
                if ty == "offset-navaid" {
                    let radial = number(node, "radial-deg").unwrap_or(0.0);
                    let distance = number(node, "distance-nm").unwrap_or(0.0);
                    let (lat, lon) = fg_navdata::direct(
                        positioned.lat,
                        positioned.lon,
                        radial,
                        distance * crate::METRES_PER_NM,
                    );
                    let mut w = Waypoint::basic(ident, lat, lon);
                    w.kind = WaypointKind::OffsetNavaid {
                        ident: ident.to_string(),
                        radial_deg: radial,
                        distance_nm: distance,
                    };
                    w
                } else {
                    Waypoint::navaid(&positioned)
                }
            }
            "runway" => {
                let ident = child_text(node, "ident")?;
                let icao = child_text(node, "icao")?;
                let nav = self.navdata()?;
                let p = nav.positioned_runway(icao, ident)?;
                let mut w = Waypoint::navaid(&p);
                w.ident = ident.to_string();
                if let Some(rwy) = nav.runway(icao, ident) {
                    w.set_runway_geometry(rwy.heading_deg, rwy.length_m);
                }
                w
            }
            "via" => {
                let airway = child_text(node, "airway")?;
                let to = child_text(node, "to")?;
                let level = number(node, "level").unwrap_or(3.0) as u32;
                Waypoint::via(airway, level, to)
            }
            "discontinuity" => Waypoint::discontinuity(),
            other => {
                let mut w = Waypoint::basic("", 0.0, 0.0);
                w.pos = None;
                w.ident = other.to_string();
                w.kind = WaypointKind::Unsupported {
                    fg_type: "unsupported",
                };
                w
            }
        };
        Some(apply_common_flags(wpt, node))
    }

    /// FG's `NavaidWaypoint::initFromProperties`: resolve the identifier; a
    /// position more than 4 km away means the file's `lon`/`lat` and the
    /// navaid disagree (FG ticket 1814) and the point is not a navaid.
    fn resolve_navaid(
        &self,
        nav: &NavData,
        ident: &str,
        lat: Option<f64>,
        lon: Option<f64>,
    ) -> Option<Positioned> {
        let (lat, lon) = lat.zip(lon).unwrap_or((0.0, 0.0));
        let p = nav.find_closest_with_ident(ident, lat, lon)?;
        let has_position = lat != 0.0 || lon != 0.0;
        if has_position && fg_navdata::distance_m(p.lat, p.lon, lat, lon) > 4000.0 {
            log::warn!("waypoint navaid for ident {ident} is too far from the specified lat/lon");
            return None;
        }
        Some(p)
    }

    fn airport_by_ident(&self, ident: &str) -> Result<Positioned, RouteParse> {
        let nav = self
            .navdata()
            .ok_or_else(|| RouteParse::new("no navigation database"))?;
        let p = nav
            .positioned_named(ident)
            .into_iter()
            .find(|p| {
                matches!(
                    p.kind,
                    fg_navdata::PositionedKind::Airport
                        | fg_navdata::PositionedKind::Heliport
                        | fg_navdata::PositionedKind::SeaplaneBase
                )
            })
            .ok_or_else(|| RouteParse::new(format!("unknown airport: {ident}")))?;
        Ok(p)
    }

    /// FG's `save` (`writeProperties`): the property list FG reads back.
    pub fn save_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        out.push_str("<PropertyList>\n");
        out.push_str("  <version type=\"int\">2</version>\n");
        if self.is_route() {
            out.push_str("  <is-route type=\"bool\">true</is-route>\n");
        }

        kv(&mut out, "flight-rules", self.flight_rules().code());
        kv(&mut out, "flight-type", self.flight_type().code());
        if !self.callsign().is_empty() {
            kv(&mut out, "callsign", self.callsign());
        }
        if !self.remarks().is_empty() {
            kv(&mut out, "remarks", self.remarks());
        }
        if !self.aircraft_type().is_empty() {
            kv(&mut out, "aircraft-type", self.aircraft_type());
        }
        out.push_str(&format!(
            "  <estimated-duration-minutes type=\"int\">{}</estimated-duration-minutes>\n",
            self.estimated_duration_minutes()
        ));
        if let Some(dep) = self.departure() {
            out.push_str("  <departure>\n");
            kv_indent(&mut out, "airport", dep.ident.as_str());
            if let Some(rwy) = self.departure_runway() {
                kv_indent(&mut out, "runway", rwy);
            }
            if let Some(sid) = self.sid() {
                kv_indent(&mut out, "sid", sid);
                if let Some(t) = self.sid_transition() {
                    kv_indent(&mut out, "sid_trans", t);
                }
            }
            out.push_str("  </departure>\n");
        }
        if let Some(dst) = self.destination() {
            out.push_str("  <destination>\n");
            kv_indent(&mut out, "airport", dst.ident.as_str());
            if let Some(rwy) = self.destination_runway() {
                kv_indent(&mut out, "runway", rwy);
            }
            if let Some(star) = self.star() {
                kv_indent(&mut out, "star", star);
                if let Some(t) = self.star_transition() {
                    kv_indent(&mut out, "star_trans", t);
                }
            }
            if let Some(app) = self.approach() {
                kv_indent(&mut out, "approach", app);
                if let Some(t) = self.approach_transition() {
                    kv_indent(&mut out, "approach_trans", t);
                }
            }
            out.push_str("  </destination>\n");
        }
        if let Some(alt) = self.alternate() {
            kv(&mut out, "alternate", alt.ident.as_str());
        }
        out.push_str("  <cruise>\n");
        if self.cruise_flight_level() > 0 {
            out.push_str(&format!(
                "    <flight-level type=\"int\">{}</flight-level>\n",
                self.cruise_flight_level()
            ));
        } else if self.cruise_altitude_ft() > 0 {
            out.push_str(&format!(
                "    <altitude-ft type=\"int\">{}</altitude-ft>\n",
                self.cruise_altitude_ft()
            ));
        } else if self.cruise_altitude_m() > 0 {
            out.push_str(&format!(
                "    <altitude-m type=\"int\">{}</altitude-m>\n",
                self.cruise_altitude_m()
            ));
        }
        if self.cruise_speed_mach() > 0.0 {
            out.push_str(&format!("    <mach>{}</mach>\n", self.cruise_speed_mach()));
        } else if self.cruise_speed_knots() > 0 {
            out.push_str(&format!(
                "    <knots type=\"int\">{}</knots>\n",
                self.cruise_speed_knots()
            ));
        } else if self.cruise_speed_kph() > 0 {
            out.push_str(&format!(
                "    <kph type=\"int\">{}</kph>\n",
                self.cruise_speed_kph()
            ));
        }
        out.push_str("  </cruise>\n");
        out.push_str("  <route>\n");
        for leg in self.legs() {
            out.push_str("    <wp>\n");
            write_waypoint(&mut out, leg.waypoint(), leg.hold_count());
            out.push_str("    </wp>\n");
        }
        out.push_str("  </route>\n");
        out.push_str("</PropertyList>\n");
        out
    }
}

fn kv(out: &mut String, name: &str, value: &str) {
    out.push_str(&format!("  <{name}>{}</{name}>\n", escape(value)));
}

fn kv_indent(out: &mut String, name: &str, value: &str) {
    out.push_str(&format!("    <{name}>{}</{name}>\n", escape(value)));
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn write_waypoint(out: &mut String, wpt: &Waypoint, hold_count: i32) {
    out.push_str(&format!("      <type>{}</type>\n", wpt.kind.as_str()));
    let flag = |name: &str, bit: u32| {
        if wpt.flag(bit) {
            Some(format!("      <{name} type=\"bool\">true</{name}>\n"))
        } else {
            None
        }
    };
    for text in [
        flag("overflight", WPT_OVERFLIGHT),
        flag("departure", WPT_DEPARTURE),
        flag("arrival", WPT_ARRIVAL),
        flag("approach", WPT_APPROACH),
        flag("miss", WPT_MISS),
        flag("generated", WPT_GENERATED),
    ]
    .into_iter()
    .flatten()
    {
        out.push_str(&text);
    }
    if let Some(airway) = &wpt.airway {
        out.push_str(&format!("      <airway>{}</airway>\n", escape(airway)));
    }
    match &wpt.kind {
        WaypointKind::Basic | WaypointKind::Navaid { .. } => {
            out.push_str(&format!("      <ident>{}</ident>\n", escape(&wpt.ident)));
            if let Some(pos) = wpt.pos {
                out.push_str(&format!("      <lon>{}</lon>\n", pos.lon));
                out.push_str(&format!("      <lat>{}</lat>\n", pos.lat));
            }
        }
        WaypointKind::Runway {
            airport, runway, ..
        } => {
            out.push_str(&format!("      <ident>{}</ident>\n", escape(runway)));
            out.push_str(&format!("      <icao>{}</icao>\n", escape(airport)));
        }
        WaypointKind::OffsetNavaid {
            ident,
            radial_deg,
            distance_nm,
        } => {
            out.push_str(&format!("      <ident>{}</ident>\n", escape(ident)));
            if let Some(pos) = wpt.pos {
                out.push_str(&format!("      <lon>{}</lon>\n", pos.lon));
                out.push_str(&format!("      <lat>{}</lat>\n", pos.lat));
            }
            out.push_str(&format!("      <radial-deg>{radial_deg}</radial-deg>\n"));
            out.push_str(&format!("      <distance-nm>{distance_nm}</distance-nm>\n"));
        }
        WaypointKind::Hold {
            right_handed,
            is_distance,
            inbound_radial_deg,
            time_or_distance,
        } => {
            out.push_str(&format!(
                "      <right-handed type=\"bool\">{right_handed}</right-handed>\n"
            ));
            out.push_str(&format!(
                "      <is-distance type=\"bool\">{is_distance}</is-distance>\n"
            ));
            out.push_str(&format!(
                "      <inbound-radial-deg>{inbound_radial_deg}</inbound-radial-deg>\n"
            ));
            out.push_str(&format!("      <td>{time_or_distance}</td>\n"));
        }
        WaypointKind::HeadingToAltitude {
            magnetic_heading_deg,
        } => {
            out.push_str(&format!("      <ident>{}</ident>\n", escape(&wpt.ident)));
            out.push_str(&format!(
                "      <heading-deg>{magnetic_heading_deg}</heading-deg>\n"
            ));
        }
        WaypointKind::Via {
            airway,
            network,
            to,
        } => {
            out.push_str(&format!("      <airway>{}</airway>\n", escape(airway)));
            out.push_str(&format!("      <level type=\"int\">{network}</level>\n"));
            out.push_str(&format!("      <to>{}</to>\n", escape(to)));
        }
        WaypointKind::Discontinuity | WaypointKind::Unsupported { .. } => {}
    }
    // The restrictions keep their unit through the file, as FG writes them.
    if wpt.altitude_restriction() != RouteRestriction::None {
        out.push_str(&format!(
            "      <alt-restrict>{}</alt-restrict>\n",
            wpt.altitude_restriction().as_str()
        ));
        let value = wpt.altitude_raw();
        match wpt.altitude_units() {
            RouteUnits::Meter => out.push_str(&format!("      <altitude-m>{value}</altitude-m>\n")),
            RouteUnits::FlightLevel => {
                out.push_str(&format!("      <flight-level>{value}</flight-level>\n"))
            }
            _ => out.push_str(&format!("      <altitude-ft>{value}</altitude-ft>\n")),
        }
        if wpt.has_constraint_altitude() {
            out.push_str(&format!(
                "      <constraint-altitude>{}</constraint-altitude>\n",
                wpt.constraint_altitude(RouteUnits::Default)
            ));
        }
    }
    if wpt.speed_restriction() != RouteRestriction::None {
        out.push_str(&format!(
            "      <speed-restrict>{}</speed-restrict>\n",
            wpt.speed_restriction().as_str()
        ));
        let value = wpt.speed_raw();
        match wpt.speed_units() {
            RouteUnits::Mach => out.push_str(&format!("      <speed-mach>{value}</speed-mach>\n")),
            RouteUnits::Kph => out.push_str(&format!("      <speed-kph>{value}</speed-kph>\n")),
            _ => out.push_str(&format!("      <speed>{value}</speed>\n")),
        }
    }
    if hold_count > 0 {
        out.push_str(&format!("      <hold-count>{hold_count}</hold-count>\n"));
    }
}

fn apply_common_flags(mut wpt: Waypoint, node: roxmltree::Node) -> Waypoint {
    for (name, bit) in [
        ("overflight", WPT_OVERFLIGHT),
        ("departure", WPT_DEPARTURE),
        ("arrival", WPT_ARRIVAL),
        ("approach", WPT_APPROACH),
        ("miss", WPT_MISS),
        ("generated", WPT_GENERATED),
    ] {
        if let Some(v) = child_text(node, name) {
            let on = v.trim() == "true" || v.trim() == "1";
            if on {
                wpt.set_flag(bit, true);
            }
        }
    }
    if let Some(airway) = child_text(node, "airway") {
        wpt.airway = Some(airway.to_string());
        // FG's `Waypt::initFromProperties`: the presence of `airway` *is* the
        // `WPT_VIA` flag.
        wpt.set_flag(crate::waypoint::WPT_VIA, true);
    }
    if let Some(restrict) = child_text(node, "alt-restrict") {
        if let Ok(r) = RouteRestriction::parse(restrict) {
            let (value, units) = if let Some(v) = number(node, "altitude-ft") {
                (v, RouteUnits::Feet)
            } else if let Some(v) = number(node, "altitude-m") {
                (v, RouteUnits::Meter)
            } else if let Some(v) = number(node, "flight-level") {
                (v, RouteUnits::FlightLevel)
            } else {
                (0.0, RouteUnits::Feet)
            };
            wpt.set_altitude(value, r, units);
            if let Some(c) = number(node, "constraint-altitude") {
                wpt.set_constraint_altitude(c);
            }
        }
    }
    if let Some(restrict) = child_text(node, "speed-restrict") {
        if let Ok(r) = RouteRestriction::parse(restrict) {
            let (value, units) = if let Some(v) = number(node, "speed-mach") {
                (v, RouteUnits::Mach)
            } else if let Some(v) = number(node, "speed-kph") {
                (v, RouteUnits::Kph)
            } else {
                (number(node, "speed").unwrap_or(0.0), RouteUnits::Knots)
            };
            wpt.set_speed(value, r, units);
        }
    }
    wpt
}

fn child<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<roxmltree::Node<'a, 'a>> {
    node.children()
        .find(|n| n.is_element() && n.tag_name().name() == name)
}

fn child_text<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    child(node, name).and_then(|n| n.text())
}

fn number(node: roxmltree::Node, name: &str) -> Option<f64> {
    child_text(node, name).and_then(|t| t.trim().parse().ok())
}

/// The altitude in feet of a stored restriction, whichever unit it is in.
pub fn altitude_ft(value: f64, units: RouteUnits) -> f64 {
    convert_altitude_units(units, RouteUnits::Feet, value)
}

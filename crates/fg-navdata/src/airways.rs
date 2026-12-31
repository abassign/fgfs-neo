//! # Mechanism: airways as ordered routes (the `via` expansion of a flight plan)
//!
//! FlightGear stores `awy.dat` as **edges** but a flight plan needs an
//! **ordered list of points**: `Airway::via(from, to)` walks
//! `Airway::_elements`, a list built once by
//! `NavDataCache::airwayWaypts` (linearise the edges into chains, `0` between
//! two disjoint sections) and then used by `Airway::canVia`/`find`/`via`
//! (`src/Navaids/NavDataCache.cxx`, `src/Navaids/airways.cxx`).
//!
//! Contract:
//! - a `via` expansion returns the points **after** `from`, up to and
//!   including `to`, in the airway's own order: forward if `from` comes first
//!   in the chain, reversed otherwise — FG does exactly this and a flight plan
//!   between the same two points must therefore come out with the same legs;
//! - a `via` that would cross a **discontinuity** (`0` in FG's list, i.e. two
//!   parts of the airway that are not connected) is *not* valid
//!   (`Airway::canVia`), and neither is one whose endpoints are not on the
//!   airway at all: both return `None`/`false`, never a partial route;
//! - `from == to` returns that one point (FG: "will cause duplicate point but
//!   that seems better than return an empty");
//! - the chain is computed on demand from the segments the loader already
//!   indexed by airway name (no second pass over `awy.dat`, no second copy of
//!   the data in memory).
//!
//! FG reference: `src/Navaids/airways.cxx` (`via`, `canVia`, `find`,
//! `loadWaypoints`), `src/Navaids/NavDataCache.cxx` (`airwayWaypts`).
//!
//! Verified by: `tests::{the_airway_chain_follows_flightgear,
//! a_via_crossing_a_discontinuity_is_rejected,
//! via_forward_and_backward_give_the_same_points_reversed}`.
//!
//! Not supported: `Airway::Network::route` (the multi-airway search between two
//! arbitrary points) — that is a route *planner* feature, not a data one, and
//! it lives in `fg-route`.

use std::collections::HashMap;

use crate::{AirwaySegment, NavData};

/// One point of an airway, as an ordered chain holds it: the identifier and the
/// position the `awy.dat` edge gave it (`NavaidWaypoint` over an `FGPositioned`).
#[derive(Clone, Debug, PartialEq)]
pub struct AirwayNode {
    pub ident: String,
    pub lat: f64,
    pub lon: f64,
}

/// An airway as a route: FG's `Airway`, linearised.
#[derive(Clone, Debug, Default)]
pub struct AirwayChain {
    pub name: String,
    /// `None` is FG's `0` entry: a discontinuity between two sections.
    pub nodes: Vec<Option<AirwayNode>>,
}

impl NavData {
    /// Every segment the `awy.dat` line named after these (`A-B` names both).
    pub fn airway_segments(&self, name: &str) -> Vec<&AirwaySegment> {
        self.by_airway
            .get(name)
            .map(|list| list.iter().filter_map(|i| self.airways.get(*i)).collect())
            .unwrap_or_default()
    }

    /// The airway linearised the way `NavDataCache::airwayWaypts` does it.
    pub fn airway_chain(&self, name: &str) -> AirwayChain {
        let segments = self.airway_segments(name);
        AirwayChain {
            name: name.to_string(),
            nodes: linearise(&segments),
        }
    }

    /// The airways through this identifier, with their chains.
    pub fn airways_through_chain(&self, ident: &str) -> Vec<AirwayChain> {
        let mut names: Vec<String> = Vec::new();
        for s in &self.airways {
            if s.from == ident || s.to == ident {
                for n in split_names(&s.name) {
                    if !names.iter().any(|k| k == n) {
                        names.push(n.to_string());
                    }
                }
            }
        }
        names.iter().map(|n| self.airway_chain(n)).collect()
    }
}

impl AirwayChain {
    fn values(&self) -> impl Iterator<Item = &AirwayNode> {
        self.nodes.iter().flatten()
    }

    /// FG's `Airway::find`: the index of a point in the chain, by identifier.
    pub fn find(&self, ident: &str) -> Option<usize> {
        self.nodes
            .iter()
            .position(|n| n.as_ref().is_some_and(|n| n.ident == ident))
    }

    /// FG's `Airway::findEnroute(ident)`.
    pub fn find_enroute(&self, ident: &str) -> Option<&AirwayNode> {
        self.find(ident).and_then(|i| self.nodes[i].as_ref())
    }

    /// The identifiers, in chain order, discontinuities dropped (for a display).
    pub fn idents(&self) -> Vec<&str> {
        self.values().map(|n| n.ident.as_str()).collect()
    }

    /// FG's `Airway::canVia`: both points on the chain, and no discontinuity
    /// between them.
    pub fn can_via(&self, from: &str, to: &str) -> bool {
        let (Some(f), Some(t)) = (self.find(from), self.find(to)) else {
            return false;
        };
        if f == t {
            return true;
        }
        let (lo, hi) = if f < t { (f, t) } else { (t, f) };
        // FG walks the *elements* between the two, so the endpoints themselves
        // are not tested: a point cannot be a discontinuity.
        self.nodes[lo + 1..hi].iter().all(Option::is_some)
    }

    /// FG's `Airway::via`: the points after `from`, up to and including `to`.
    pub fn via(&self, from: &str, to: &str) -> Option<Vec<AirwayNode>> {
        let f = self.find(from)?;
        let t = self.find(to)?;
        if !self.can_via(from, to) {
            return None;
        }
        if f == t {
            return self.nodes[t].as_ref().map(|n| vec![n.clone()]);
        }
        let mut out = Vec::new();
        if f < t {
            for i in f + 1..=t {
                out.push(self.nodes[i].clone()?);
            }
        } else {
            for i in (t..f).rev() {
                out.push(self.nodes[i].clone()?);
            }
        }
        Some(out)
    }
}

/// `awy.dat` names a segment for one or more airways: `"A1-B2"` is both.
pub fn split_names(name: &str) -> impl Iterator<Item = &str> {
    name.split('-').filter(|p| !p.is_empty())
}

/// FG's linearisation of a set of edges into one or more ordered chains.
///
/// The algorithm is `NavDataCache::airwayWaypts` line for line: take the first
/// unused edge, grow the chain at either end while edges are connected to it,
/// and when nothing connects any more start a new section (separated by
/// `None`). Nodes are identified by **identifier and position**, which is what
/// FG's `PositionedID` gives it: the same identifier in two places is two
/// points, and joining across them would be a bug.
fn linearise(segments: &[&AirwaySegment]) -> Vec<Option<AirwayNode>> {
    let mut pos: HashMap<NodeKey, (f64, f64)> = HashMap::new();
    let mut key = |ident: &str, lat: f64, lon: f64| -> NodeKey {
        let k = (
            ident.to_string(),
            (lat * 1e6).round() as i64,
            (lon * 1e6).round() as i64,
        );
        pos.insert(k.clone(), (lat, lon));
        k
    };
    let mut raw: Vec<(NodeKey, NodeKey)> = segments
        .iter()
        .map(|s| {
            (
                key(&s.from, s.from_lat, s.from_lon),
                key(&s.to, s.to_lat, s.to_lon),
            )
        })
        .collect();

    let mut result: Vec<Option<AirwayNode>> = Vec::new();
    while !raw.is_empty() {
        let mut did_add_edge = false;
        let mut seen: std::collections::HashSet<NodeKey> = std::collections::HashSet::new();
        let mut next: Vec<(NodeKey, NodeKey)> = Vec::new();
        let mut linear: std::collections::VecDeque<NodeKey> = std::collections::VecDeque::new();

        let (mut first_id, mut last_id) = raw.remove(0);
        linear.push_back(first_id.clone());
        linear.push_back(last_id.clone());
        seen.insert(first_id.clone());
        seen.insert(last_id.clone());

        while !raw.is_empty() {
            let (a, b) = raw.remove(0);
            let seen_first = seen.contains(&a);
            let seen_second = seen.contains(&b);

            if !seen_first && !seen_second {
                next.push((a, b));
                if raw.is_empty() {
                    raw = std::mem::take(&mut next);
                    if !did_add_edge {
                        break; // disjoint: the outer loop starts a new section
                    }
                    did_add_edge = false;
                }
                continue;
            }

            if seen_first && a == first_id {
                linear.push_front(b.clone());
                first_id = b.clone();
                seen.insert(b);
            } else if seen_second && b == first_id {
                linear.push_front(a.clone());
                first_id = a.clone();
                seen.insert(a);
            } else if seen_first && a == last_id {
                linear.push_back(b.clone());
                last_id = b.clone();
                seen.insert(b);
            } else if seen_second && b == last_id {
                linear.push_back(a.clone());
                last_id = a.clone();
                seen.insert(a);
            }
            did_add_edge = true;

            if raw.is_empty() {
                raw = std::mem::take(&mut next);
            }
        }

        if !result.is_empty() {
            result.push(None);
        }
        result.extend(linear.into_iter().map(|k| {
            let (lat, lon) = pos[&k];
            Some(AirwayNode {
                ident: k.0,
                lat,
                lon,
            })
        }));
    }
    result
}

/// Identifier plus position: two stations with the same identifier are not the
/// same node (`awy.dat` gives every edge its coordinates).
type NodeKey = (String, i64, i64);

//! Live property tree from FG's `/PropertyTreeMirror/<path>` websocket.
//!
//! FG's httpd pushes, on the same connection (max 10 Hz, interval
//! `/sim/http/property-websocket/update-interval-secs`):
//!
//! ```json
//! {"created":[{"path":"/position/latitude-deg","id":12,"type":"double","value":47.2,...}],
//!  "changed":[[12, 47.2602]],
//!  "removed":[15]}
//! ```
//!
//! So the client keeps the tree itself: the first `created` batch is the
//! whole subtree, after that only what changed travels (a few hundred bytes
//! per frame instead of the ~1.7 MB of a `/json/?d=5` snapshot).
//!
//! Reference: `flightgear/src/Network/http/MirrorPropertyTreeWebsocket.cxx`;
//! the ids are connection-local and the value can be missing (`"value": null`
//! for branches and for nodes without a value).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use fg_scene::props::{PropMap, PropValue};
use serde_json::Value as Json;

use crate::ws::WsClient;
use crate::{Snapshot, state_from_props};

/// The mirrored tree, kept in sync with FG by deltas.
///
/// Deliberately socket-free: this is the part with the interesting semantics
/// (ids, `created`/`changed`/`removed`) and it is tested without FG.
#[derive(Default)]
pub struct MirrorTree {
    props: PropMap,
    /// FG connection-local id -> property path.
    ids: HashMap<u64, String>,
    /// How many delta messages have been applied (diagnostics).
    messages: u64,
}

/// What one delta changed (for logging and "is it live?" tests).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Delta {
    pub created: usize,
    pub changed: usize,
    pub removed: usize,
}

impl Delta {
    pub fn is_empty(self) -> bool {
        self.created == 0 && self.changed == 0 && self.removed == 0
    }
}

impl MirrorTree {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply one delta message to the tree.
    pub fn apply(&mut self, json: &Json) -> anyhow::Result<Delta> {
        let mut delta = Delta::default();
        self.messages += 1;

        for node in array(json, "created") {
            let Some(path) = node.get("path").and_then(Json::as_str) else {
                continue;
            };
            if let Some(id) = node.get("id").and_then(Json::as_u64) {
                self.ids.insert(id, path.to_string());
            }
            if let Some(value) = node.get("value").and_then(prop_value) {
                self.props.insert(path.to_string(), value);
            }
            delta.created += 1;
        }

        // `changed` is a list of [id, value] pairs.
        for change in array(json, "changed") {
            let Some(id) = change.get(0).and_then(Json::as_u64) else {
                continue;
            };
            let value = change.get(1).and_then(prop_value);
            match (self.ids.get(&id), value) {
                (Some(path), Some(value)) => {
                    self.props.insert(path.clone(), value);
                    delta.changed += 1;
                }
                // A value can become "none" (type NONE): drop the entry so the
                // property reads as absent, like FG's tree does.
                (Some(path), None) => {
                    self.props.remove(path);
                    delta.changed += 1;
                }
                // Unknown id: FG recycles the ids of removed nodes, so a change
                // for an id we do not know is a protocol hiccup, not an error.
                (None, _) => {}
            }
        }

        for id in array(json, "removed") {
            let Some(id) = id.as_u64() else { continue };
            if let Some(path) = self.ids.remove(&id) {
                self.props.remove(&path);
                delta.removed += 1;
            }
        }

        Ok(delta)
    }

    pub fn props(&self) -> &PropMap {
        &self.props
    }

    pub fn len(&self) -> usize {
        self.props.len()
    }

    pub fn is_empty(&self) -> bool {
        self.props.is_empty()
    }

    pub fn messages(&self) -> u64 {
        self.messages
    }

    /// The renderer's view of the state, derived from the same tree as the
    /// animated properties (so they are coherent by construction).
    pub fn snapshot(&self) -> anyhow::Result<Snapshot> {
        Ok(Snapshot {
            state: state_from_props(&self.props)?,
            props: self.props.clone(),
        })
    }
}

/// A live mirror: socket plus the tree it feeds.
pub struct PropertyMirror {
    ws: WsClient,
    tree: MirrorTree,
}

impl PropertyMirror {
    /// Connect and wait for the initial tree (`path` is `/` for everything).
    ///
    /// `timeout` bounds the handshake and the first message; a loaded aircraft
    /// sends its whole subtree in one `created` batch.
    pub fn connect(addr: &str, path: &str, timeout: Duration) -> anyhow::Result<Self> {
        let ws = WsClient::connect(addr, &format!("/PropertyTreeMirror{path}"), timeout)
            .with_context(|| format!("mirror delle proprieta' di FG ({addr}{path})"))?;
        let mut mirror = Self {
            ws,
            tree: MirrorTree::new(),
        };
        let deadline = Instant::now() + timeout;
        while mirror.tree.is_empty() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || mirror.ws.is_closed() {
                return Err(anyhow!(
                    "nessuna proprieta' ricevuta dal mirror di FG: il path {path} esiste?"
                ));
            }
            mirror.poll(left)?;
        }
        Ok(mirror)
    }

    /// Read what FG sent within `timeout` and apply it.
    pub fn poll(&mut self, timeout: Duration) -> anyhow::Result<Delta> {
        let mut total = Delta::default();
        for text in self.ws.poll_texts(timeout)? {
            let json: Json = serde_json::from_str(&text)
                .with_context(|| format!("delta del mirror non JSON ({:.200})", text))?;
            let delta = self.tree.apply(&json)?;
            total.created += delta.created;
            total.changed += delta.changed;
            total.removed += delta.removed;
        }
        Ok(total)
    }

    pub fn tree(&self) -> &MirrorTree {
        &self.tree
    }

    pub fn snapshot(&self) -> anyhow::Result<Snapshot> {
        self.tree.snapshot()
    }

    pub fn is_closed(&self) -> bool {
        self.ws.is_closed()
    }

    /// Bytes received on the websocket (for comparing against `/json/` polls).
    pub fn bytes_read(&self) -> u64 {
        self.ws.bytes_read()
    }

    /// Keep the connection alive while nothing changes (FG answers pings).
    pub fn keepalive(&mut self) -> anyhow::Result<()> {
        self.ws.send_ping(b"fgp")
    }
}

fn array<'a>(json: &'a Json, key: &str) -> &'a [Json] {
    json.get(key)
        .and_then(Json::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn prop_value(json: &Json) -> Option<PropValue> {
    match json {
        Json::Number(n) => n.as_f64().map(PropValue::Number),
        Json::Bool(b) => Some(PropValue::Bool(*b)),
        Json::String(s) => Some(PropValue::Text(s.clone())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn initial() -> Json {
        json!({"created": [
            {"path": "/position/latitude-deg", "id": 1, "type": "double", "value": 47.0},
            {"path": "/position/longitude-deg", "id": 2, "type": "double", "value": 11.0},
            {"path": "/position/altitude-ft", "id": 3, "type": "double", "value": 1900.0},
            {"path": "/orientation/heading-deg", "id": 4, "type": "double", "value": 80.0},
            {"path": "/orientation/pitch-deg", "id": 5, "type": "double", "value": 0.0},
            {"path": "/orientation/roll-deg", "id": 6, "type": "double", "value": 0.0},
            {"path": "/gear/gear-position-norm", "id": 7, "type": "double", "value": 1.0},
            {"path": "/sim/model/empty-branch", "id": 8, "type": "-", "value": null}
        ]})
    }

    #[test]
    fn initial_tree_then_deltas() {
        let mut tree = MirrorTree::new();

        let d = tree.apply(&initial()).unwrap();
        assert_eq!(d.created, 8);
        assert_eq!(tree.len(), 7, "i rami senza valore non entrano");

        let st = tree.snapshot().unwrap().state;
        assert_eq!(st.lat_deg, 47.0);
        assert_eq!(st.heading_deg, 80.0);
        assert!((st.alt_m - 579.12).abs() < 1e-3, "piedi -> metri");

        // a change by id moves the value, no path in the message
        let d = tree
            .apply(&json!({"changed": [[1, 47.5], [8, null]]}))
            .unwrap();
        assert_eq!(d.changed, 2);
        assert_eq!(tree.snapshot().unwrap().state.lat_deg, 47.5);
        assert_eq!(tree.len(), 7, "un cambio nullo non crea voci");

        // removed ids disappear from the map
        let d = tree.apply(&json!({"removed": [7]})).unwrap();
        assert_eq!(d.removed, 1);
        assert!(!tree.props().contains_key("/gear/gear-position-norm"));

        // a change for an unknown id is ignored, not fatal
        let d = tree.apply(&json!({"changed": [[999, 1.0]]})).unwrap();
        assert!(d.is_empty());
    }

    #[test]
    fn empty_or_odd_messages_are_harmless() {
        let mut tree = MirrorTree::new();
        assert!(tree.apply(&json!({})).unwrap().is_empty());
        assert!(tree.apply(&json!({"created": []})).unwrap().is_empty());
        assert!(
            tree.apply(&json!({"created": [{"id": 3}]}))
                .unwrap()
                .is_empty()
        );
        assert_eq!(tree.len(), 0);
    }

    #[test]
    fn state_needs_position() {
        let mut tree = MirrorTree::new();
        tree.apply(&json!({"created": [{"path": "/foo", "id": 1, "value": 1.0}]}))
            .unwrap();
        let err = tree.snapshot().unwrap_err().to_string();
        assert!(err.contains("/position/latitude-deg"), "errore: {err}");
    }
}

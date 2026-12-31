//! Debug tab: active aircraft lights as the live viewer reports them.

use serde_json::{Value, json};

/// `GET /api/lights` — proxy of the viewer's `lights` command.
///
/// Without a viewer the answer is `live: false` with an empty list, so the
/// page says "nessun renderer in esecuzione" instead of showing stale names.
pub fn api_lights() -> Value {
    let Some(lines) = crate::viewer_api_lines("lights") else {
        return json!({"live": false, "count": 0, "declared": 0, "lights": []});
    };
    let text = lines.join("");
    if let Some(rest) = text.strip_prefix("error:") {
        return json!({
            "live": true, "count": 0, "declared": 0, "lights": [],
            "error": rest.trim(),
        });
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(mut value) => {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("live".into(), Value::Bool(true));
            }
            value
        }
        Err(e) => json!({"live": true, "error": format!("risposta luci non valida: {e}")}),
    }
}

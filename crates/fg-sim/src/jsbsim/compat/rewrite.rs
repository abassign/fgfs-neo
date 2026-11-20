//! # JS-02: the aircraft's `<output>` blocks, removed from the model copy
//!
//! **Workaround.** An aircraft's `<output>` elements are *logging* lists for a
//! stand-alone JSBSim, and on the G91 they name the PHI instrument properties
//! that only FlightGear's Nasal creates (plus a malformed path, `route[`).
//! JSBSim resolves them while **loading** the model, so it aborts before any
//! `--property` seed can help. The renderer writes its own outputs
//! ([`super::super::root::with_inputs_and_outputs`]), so the copies are dropped.
//! The aircraft file is never touched.
//!
//! Verified by: `the_aircraft_output_blocks_are_dropped_from_the_copy`.
//!
//! Removal condition: the model can be given our streams without editing its
//! XML (e.g. an FDM that ignores its own `<output>` when given one).

/// The model's own `<output>` blocks, removed.
///
/// They are **logging** directives: an aircraft lists the properties it wants in
/// JSBSim's own CSV/log, and on the G91 that list contains the PHI instrument
/// properties (`systems/gauges/PHI/…`) which only FlightGear's Nasal creates,
/// plus a malformed path (`route[`). A stand-alone JSBSim resolves them while
/// *loading* the model and aborts — before any `--property` seed can help. The
/// renderer writes its own outputs ([`with_inputs_and_outputs`]), so the copies
/// are dropped from the cache model; the aircraft file is never touched.
///
/// Returns the XML and how many elements were removed.
pub(crate) fn without_outputs(xml: &str) -> (String, usize) {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    let mut dropped = 0;
    let mut in_comment = false;
    while !rest.is_empty() {
        let next = rest.find(['<', '-']).unwrap_or(rest.len());
        if next == rest.len() {
            out.push_str(rest);
            break;
        }
        let tail = &rest[next..];
        let skip = if tail.starts_with("<!--") {
            in_comment = true;
            4
        } else if tail.starts_with("-->") {
            in_comment = false;
            3
        } else if !in_comment && (tail.starts_with("<output>") || tail.starts_with("<output ")) {
            // `<output .../>` ends at its first `>`; `<output …>…</output>` at
            // the closing tag (or the end of the document, which JSBSim would
            // reject anyway).
            let close = tail.find('>').unwrap_or(tail.len() - 1);
            let self_closing = close > 0 && tail[..close].ends_with('/');
            let end = if self_closing {
                close + 1
            } else {
                tail[close..]
                    .find("</output>")
                    .map(|at| close + at + "</output>".len())
                    .unwrap_or(tail.len())
            };
            out.push_str(&rest[..next]);
            rest = &rest[next + end..];
            dropped += 1;
            continue;
        } else {
            next + tail.chars().next().map_or(1, char::len_utf8)
        };
        out.push_str(&rest[..skip]);
        rest = &rest[skip..];
    }
    (out, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The aircraft's `<output>` blocks are logging lists with FG-only
    /// properties (the G91's PHI instruments) and JSBSim aborts on them while
    /// loading the model: they must go, while `<input>`/`<property>` and the
    /// text inside comments stay.
    #[test]
    fn the_aircraft_output_blocks_are_dropped_from_the_copy() {
        let xml = r#"<fdm_config>
  <!-- <output type="TEXT">inside a comment</output> -->
  <input type="SOCKET" port="5511"/>
  <output type="TEXT">
        <property>systems/gauges/PHI/program/route-from-text</property>
  </output>
  <output type="CSV" file="x.csv"/>
</fdm_config>
"#;
        let (out, dropped) = without_outputs(xml);
        assert_eq!(dropped, 2, "{out}");
        // Only the one inside the comment survives.
        assert_eq!(out.matches("<output").count(), 1, "{out}");
        assert!(!out.contains("route-from-text"));
        assert!(!out.contains("x.csv"));
        assert!(out.contains("<input type=\"SOCKET\" port=\"5511\"/>"));
        assert!(out.contains("inside a comment"));
        assert!(out.trim_end().ends_with("</fdm_config>"));
    }
}

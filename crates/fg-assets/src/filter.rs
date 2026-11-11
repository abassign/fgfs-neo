//! Which parts of a model to load: exclusion (`skip`) and **selection**
//! (`only`).
//!
//! Per-part debugging: instead of commenting out `<model>` entries in the
//! aircraft XML (FlightGear data, never edited), load **only** the piece of
//! interest and look at it close up. Same idea for objects inside an `.ac`:
//! `--only-object PTR175` keeps only meshes with that name.
//!
//! The rules are deliberately simple and additive:
//!
//! * empty `only` / `only_object` = keep everything (no selection active);
//! * otherwise keep what contains **at least one** of the patterns;
//! * `skip` / `skip_object` win (explicit exclusion);
//! * matching is "contains" (case-sensitive): a partial path or name is enough,
//!   which is how one searches inside an aircraft.

use std::collections::HashSet;

/// Filter applied while loading the model tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelFilter {
    /// Drop sub-models whose path contains any of these strings.
    pub skip: Vec<String>,
    /// Load only sub-models whose path contains one of these.
    pub only: Vec<String>,
    /// Drop AC3D objects whose name **starts with** any of these prefixes.
    pub skip_object: Vec<String>,
    /// Load only AC3D objects whose name **contains** one of these.
    pub only_object: Vec<String>,
}

impl ModelFilter {
    /// No filter: load everything (normal behaviour).
    pub fn is_empty(&self) -> bool {
        self.skip.is_empty()
            && self.only.is_empty()
            && self.skip_object.is_empty()
            && self.only_object.is_empty()
    }

    /// Is a **selection** active (not just exclusions)?
    pub fn is_only(&self) -> bool {
        !self.only.is_empty() || !self.only_object.is_empty()
    }

    /// Should the sub-model with this path be loaded?
    pub fn keep_path(&self, path: &str) -> bool {
        let skipped = self.skip.iter().any(|s| path.contains(s.as_str()));
        if skipped {
            return false;
        }
        self.only.is_empty() || self.only.iter().any(|s| path.contains(s.as_str()))
    }

    /// Should the AC3D object with this name be kept?
    pub fn keep_object(&self, name: &str) -> bool {
        if self
            .skip_object
            .iter()
            .any(|p| name.starts_with(p.as_str()))
        {
            return false;
        }
        self.only_object.is_empty() || self.only_object.iter().any(|s| name.contains(s.as_str()))
    }

    /// Should this geometry file (the **resolved** path, e.g.
    /// `.../Parts/Canopy/Lateral_Panels_Left/Radio/PTR175.ac`) be loaded?
    ///
    /// Needed because the `<path>` declared in XMLs is often just the file name
    /// (`PTR175.ac`): a filter on `Radio/PTR175` would never match it.
    pub fn keep_geometry(&self, path: &std::path::Path) -> bool {
        self.only.is_empty()
            || self
                .only
                .iter()
                .any(|s| path.to_string_lossy().contains(s.as_str()))
    }

    /// `skip_object` prefixes as a set (the AC3D reader wants it).
    pub fn skip_object_set(&self) -> HashSet<String> {
        self.skip_object.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn only_object(p: &str) -> ModelFilter {
        ModelFilter {
            only_object: vec![p.to_string()],
            ..Default::default()
        }
    }

    #[test]
    fn no_filter_keeps_everything() {
        let f = ModelFilter::default();
        assert!(f.is_empty() && !f.is_only());
        assert!(f.keep_path("Aircraft/X/Models/Y.xml"));
        assert!(f.keep_object("qualsiasi"));
    }

    #[test]
    fn only_object_selects_by_substring() {
        let f = only_object("PTR175");
        assert!(f.is_only());
        assert!(f.keep_object("PTR175"));
        assert!(f.keep_object("PTR175_glass.001"));
        assert!(!f.keep_object("arrow (Meshed)"));
        // la selezione sugli oggetti non tocca i percorsi
        assert!(f.keep_path("Aircraft/X/Models/Y.xml"));
    }

    #[test]
    fn only_path_selects_submodels() {
        let f = ModelFilter {
            only: vec!["Lateral_Panels_Left/Radio".into()],
            ..Default::default()
        };
        assert!(f.keep_path("Models/Parts/Canopy/Lateral_Panels_Left/Radio/PTR175.xml"));
        assert!(!f.keep_path("Models/Parts/Wing/Wing.xml"));
        // e non filtra gli oggetti dentro il modello scelto
        assert!(f.keep_object("tutto"));
    }

    #[test]
    fn geometry_is_matched_on_the_resolved_path() {
        let f = ModelFilter {
            only: vec!["Radio/PTR175".into()],
            ..Default::default()
        };
        let hit =
            std::path::Path::new("/ac/Models/Parts/Canopy/Lateral_Panels_Left/Radio/PTR175.ac");
        let miss = std::path::Path::new("/ac/Models/Parts/Wing/Wing.ac");
        assert!(f.keep_geometry(hit));
        assert!(!f.keep_geometry(miss));
        // senza selezione si tiene tutto
        assert!(ModelFilter::default().keep_geometry(miss));
    }

    #[test]
    fn skip_wins_over_only() {
        let f = ModelFilter {
            only: vec!["Radio".into()],
            skip: vec!["Radio/PTR175-mount".into()],
            ..Default::default()
        };
        assert!(f.keep_path("Parts/Radio/PTR175.xml"));
        assert!(!f.keep_path("Parts/Radio/PTR175-mount.xml"));
        let f = ModelFilter {
            only_object: vec!["gear".into()],
            skip_object: vec!["gear-door".into()],
            ..Default::default()
        };
        assert!(f.keep_object("gear-front-jack-015"));
        assert!(!f.keep_object("gear-door_sx"));
    }
}

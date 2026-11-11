//! Aircraft catalog: FlightGear's own rules for what an aircraft is and where
//! its pictures are.
//!
//! A folder is an aircraft when it holds at least one `*-set.xml`; each such
//! file is a *set* (a variant: `<sim><variant-of>` chains it to its parent, and
//! `<sim><primary-set>` marks a family root). Previews come from the data, never
//! from a convention we invent here:
//!
//! 1. `<sim><previews><preview><path>` — what the FG launcher shows, one image
//!    per variant (MD-11: `gui/splash/md-11f-ge.png`, `…-pw.png`, …);
//! 2. the legacy `<sim><startup><splash-texture>` list (G91-R1B);
//! 3. any image in `<folder>/Splash/`, sorted (the analogue of FG's own
//!    `<FG_ROOT>/Textures/Splash*.{png,jpg}` fallback);
//! 4. `<sim><thumbnail>` or `<folder>/thumbnail.jpg` (FG's list thumbnail).
//!
//! The result is written to `airplanes.json` next to the thumbnails: the list the
//! page shows, kept as data instead of being re-derived in the browser.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Version of the `airplanes.json` layout.
pub const VERSION: u32 = 1;

/// Width of a list thumbnail: the splash images are 1–2 MB, a row needs ~120 px.
const THUMB_W: u32 = 480;

/// One set file (`<name>-set.xml`): a variant of the model in this folder.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Variant {
    /// Set name (`MD-11F-GE`): the identifier the renderer and the page use.
    pub set: String,
    /// The `-set.xml` this variant was read from.
    pub set_file: PathBuf,
    /// Model XML (`Models/….xml`), what `--aircraft` loads.
    pub model: Option<PathBuf>,
    /// `<sim><description>`: the name FG's launcher lists.
    pub title: String,
    /// Splash images of this variant, in the order the data declares them.
    pub previews: Vec<PathBuf>,
    /// Cached thumbnail of `previews[0]`.
    pub thumb: Option<PathBuf>,
    /// The family root (no `<variant-of>`, or `<primary-set>true</primary-set>`).
    pub primary: bool,
    /// `<sim><variant-of>`: the set this one is a variant of.
    pub variant_of: Option<String>,
    /// `<sim><exclude-from-gui>`: FG hides it in the launcher, so the page does.
    pub excluded: bool,
}

/// One aircraft folder, with all the sets inside it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Model {
    /// Folder name: the identity of the model (`G91-R1B_HD`, `MD-11`).
    pub dir: String,
    pub folder: PathBuf,
    /// Description of the family root, when the folder declares one.
    pub title: String,
    /// List thumbnail: the root variant's preview, else `thumbnail.jpg`.
    pub thumb: Option<PathBuf>,
    pub variants: Vec<Variant>,
}

/// The whole scan of one aircraft folder.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub version: u32,
    /// When the scan ran (ISO-8601, UTC).
    pub generated: String,
    /// The folder that was scanned.
    pub root: PathBuf,
    pub aircraft: Vec<Model>,
    /// Folders skipped, with the reason (not an aircraft, unreadable set file…).
    pub skipped: Vec<String>,
}

/// Scan `root` for aircraft, following FG's rules. Never fails: a folder that
/// cannot be read is reported in `skipped`, because a launcher that shows
/// nothing and says nothing is worse than one that shows what it found.
pub fn scan(root: &Path) -> Catalog {
    let mut catalog = Catalog {
        version: VERSION,
        generated: iso8601(SystemTime::now()),
        root: root.to_path_buf(),
        aircraft: Vec::new(),
        skipped: Vec::new(),
    };
    let Ok(entries) = std::fs::read_dir(root) else {
        catalog
            .skipped
            .push(format!("{}: unreadable", root.display()));
        return catalog;
    };
    let mut folders: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    folders.sort();
    for folder in folders {
        let dir = match folder.file_name().and_then(|n| n.to_str()) {
            Some(name) => name.to_string(),
            None => continue,
        };
        let sets = set_files(&folder);
        if sets.is_empty() {
            catalog
                .skipped
                .push(format!("{dir}: no *-set.xml (not an aircraft)"));
            continue;
        }
        let mut variants: Vec<Variant> = sets
            .iter()
            .filter_map(|set_file| read_variant(&folder, set_file))
            .collect();
        if variants.is_empty() {
            catalog.skipped.push(format!("{dir}: no readable -set.xml"));
            continue;
        }
        sort_variants(&mut variants);
        let title = variants
            .iter()
            .find(|v| v.primary)
            .map(|v| v.title.clone())
            .unwrap_or_default();
        let thumb = variants
            .iter()
            .find(|v| v.primary)
            .or_else(|| variants.first())
            .and_then(|v| v.thumb.clone())
            .or_else(|| thumbnail(&folder));
        catalog.aircraft.push(Model {
            dir,
            folder,
            title,
            thumb,
            variants,
        });
    }
    catalog
}

/// `<name>-set.xml` files of a folder, sorted by name.
fn set_files(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with("-set.xml"))
        })
        .collect();
    out.sort();
    out
}

/// Order the sets of a folder: roots first, each followed by its own variants,
/// so the list reads like the hierarchy FG shows.
fn sort_variants(variants: &mut [Variant]) {
    let primaries: Vec<String> = variants
        .iter()
        .filter(|v| v.variant_of.is_none())
        .map(|v| v.set.clone())
        .collect();
    variants.sort_by(
        |a, b| match (child_of(a, &primaries), child_of(b, &primaries)) {
            (None, None) | (Some(_), Some(_)) => a.set.cmp(&b.set),
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
        },
    );
}

/// Parent set of a variant, when the parent lives in the same folder.
fn child_of<'a>(variant: &'a Variant, primaries: &[String]) -> Option<&'a str> {
    variant
        .variant_of
        .as_deref()
        .filter(|parent| primaries.iter().any(|p| p == parent))
}

fn read_variant(folder: &Path, set_file: &Path) -> Option<Variant> {
    let set = set_file
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix("-set.xml"))
        .map(str::to_string)?;
    let mut tree = fg_props::Tree::new();
    fg_assets::nasal_host::load_aircraft_defaults(&mut tree, set_file, &[folder.to_path_buf()])
        .ok()?;
    let text = |path: &str| {
        tree.get_text(path)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let title = text("/sim/description").unwrap_or_else(|| set.clone());
    let variant_of = text("/sim/variant-of");
    let excluded = tree.get_bool("/sim/exclude-from-gui", false);
    let primary = variant_of.is_none() || tree.get_bool("/sim/primary-set", false);
    Some(Variant {
        model: model_xml(folder, &set),
        set,
        set_file: set_file.to_path_buf(),
        title,
        previews: previews(folder, &tree),
        thumb: None,
        primary,
        variant_of,
        excluded,
    })
}

/// Splash images of a variant, in FG's order of preference.
fn previews(folder: &Path, tree: &fg_props::Tree) -> Vec<PathBuf> {
    // 1. <sim><previews><preview><path> — the FG launcher's own source.
    let mut out = Vec::new();
    if let Some(node) = tree.get_node("/sim/previews") {
        for child in tree.children(node, Some("preview")) {
            push_image(
                &mut out,
                folder,
                tree,
                &format!("{}/path", tree.path_of(child)),
            );
        }
    }
    // 2. <sim><startup><splash-texture> — the legacy splash list.
    if out.is_empty()
        && let Some(node) = tree.get_node("/sim/startup")
    {
        for child in tree.children(node, Some("splash-texture")) {
            push_image(&mut out, folder, tree, &tree.path_of(child));
        }
    }
    // 3. <folder>/Splash/*.{png,jpg,jpeg} — what a model ships next to its data.
    if out.is_empty() {
        for name in ["Splash", "splash"] {
            let dir = folder.join(name);
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut images: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_file() && is_image(path))
                .collect();
            images.sort();
            out.extend(images);
            if !out.is_empty() {
                break;
            }
        }
    }
    // 4. <sim><thumbnail> / thumbnail.jpg — FG's list thumbnail, used as splash.
    if out.is_empty() {
        if let Some(node) = tree.get_node("/sim/thumbnail") {
            push_image(&mut out, folder, tree, &tree.path_of(node));
        }
        if out.is_empty() {
            out.extend(thumbnail(folder));
        }
    }
    out
}

/// Resolve one declared path (`Aircraft/<dir>/x.png`, `gui/splash/x.png`, or an
/// absolute path) and keep it only when the file is really there.
fn push_image(out: &mut Vec<PathBuf>, folder: &Path, tree: &fg_props::Tree, path: &str) {
    let Some(value) = tree
        .get_text(path)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    if let Some(found) = resolve(folder, &value)
        && !out.contains(&found)
    {
        out.push(found);
    }
}

fn resolve(folder: &Path, value: &str) -> Option<PathBuf> {
    let dir = folder.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let rel = value
        .strip_prefix(&format!("Aircraft/{dir}/"))
        .unwrap_or(value);
    let path = if Path::new(rel).is_absolute() {
        PathBuf::from(rel)
    } else {
        folder.join(rel)
    };
    path.is_file().then_some(path)
}

fn thumbnail(folder: &Path) -> Option<PathBuf> {
    let path = folder.join("thumbnail.jpg");
    path.is_file().then_some(path)
}

fn is_image(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("png" | "jpg" | "jpeg")
    )
}

/// `<aereo>/Models/<nome>.xml`, with a fallback on the first plausible XML.
fn model_xml(folder: &Path, set: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(folder.join("Models")).ok()?;
    let lowered = set.to_lowercase();
    let mut best: Option<(i32, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("xml") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let stem_low = stem.to_lowercase();
        let mut score = 0;
        if stem_low == lowered {
            score += 100;
        } else if stem_low.starts_with(&lowered) {
            score += 60;
        } else if stem_low.contains(&lowered) {
            score += 40;
        }
        for noise in ["common", "test", "jsbsim", "params", "views", "dialog"] {
            if stem_low.contains(noise) {
                score -= 50;
            }
        }
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, path));
        }
    }
    best.map(|(_, path)| path)
}

/// Build the list thumbnails of a catalog. Returns how many were generated and
/// how many failed; existing ones are reused (their name is derived from the
/// source file and its size/mtime, so a changed splash gets a new thumbnail).
pub fn ensure_thumbs(catalog: &mut Catalog, cache: &Path) -> (usize, usize) {
    let mut generated = 0;
    let mut failed = 0;
    for model in &mut catalog.aircraft {
        for variant in &mut model.variants {
            let Some(source) = variant.previews.first() else {
                continue;
            };
            match thumb(source, cache) {
                Some((path, fresh)) => {
                    generated += usize::from(fresh);
                    variant.thumb = Some(path);
                }
                None => failed += 1,
            }
        }
        model.thumb = model
            .variants
            .iter()
            .find(|v| v.primary)
            .or_else(|| model.variants.first())
            .and_then(|v| v.thumb.clone())
            .or_else(|| model.thumb.clone());
    }
    (generated, failed)
}

/// Thumbnail of one splash image, in `cache`. The second value says whether it
/// was generated now (the cache already had it otherwise).
fn thumb(source: &Path, cache: &Path) -> Option<(PathBuf, bool)> {
    let meta = std::fs::metadata(source).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = fnv1a(format!(
        "{}\u{1}{}\u{1}{mtime}",
        source.display(),
        meta.len()
    ));
    let out = cache.join(format!("{key:016x}.png"));
    if out.is_file() {
        return Some((out, false));
    }
    std::fs::create_dir_all(cache).ok()?;
    let image = image::open(source).ok()?;
    let small = image.thumbnail(THUMB_W, THUMB_W);
    small.save(&out).ok()?;
    Some((out, true))
}

/// FNV-1a: a stable name for a cache file, no dependencies.
fn fnv1a(text: String) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Write the catalog where tools (and the next run) can read it.
pub fn save(catalog: &Catalog, path: &Path) -> anyhow::Result<()> {
    use anyhow::Context as _;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creo {}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(catalog).context("serializzo airplanes.json")?;
    std::fs::write(path, format!("{text}\n")).with_context(|| format!("scrivo {}", path.display()))
}

/// `2026-11-11T14:30:00Z`, UTC, from the system clock.
fn iso8601(time: SystemTime) -> String {
    iso8601_from_secs(
        time.duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    )
}

/// Same, from seconds since the Unix epoch (used by `launcher-memory.json`).
pub fn iso8601_from_secs(secs: u64) -> String {
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // civil_from_days (Howard Hinnant): 1970-01-01 is day 0.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A throw-away aircraft tree; `Temp` removes it on drop.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "fg-launcher-aircraft-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("temp dir");
            Temp(dir)
        }

        fn file(&self, rel: &str, text: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, text).expect("write");
            path
        }

        /// A 2x1 image, so the thumbnail code has something real to decode.
        /// The format follows the extension (`thumbnail.jpg` is a real JPEG).
        fn png(&self, rel: &str) {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            let rgb = image::RgbImage::from_pixel(2, 1, image::Rgb([10, 20, 30]));
            rgb.save(&path).expect("image");
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn set(description: &str, extra: &str) -> String {
        format!(
            "<PropertyList>\n  <sim>\n    <description>{description}</description>\n{extra}\n    <flight-model>jsb</flight-model>\n  </sim>\n</PropertyList>\n"
        )
    }

    #[test]
    fn a_folder_without_a_set_file_is_not_an_aircraft() {
        let temp = Temp::new("no-set");
        temp.file("Tools/readme.txt", "not an aircraft");
        temp.file("Plane/Plane-set.xml", &set("A plane", ""));
        let catalog = scan(&temp.0);
        assert_eq!(catalog.version, VERSION);
        assert_eq!(catalog.aircraft.len(), 1, "only the folder with a -set.xml");
        assert_eq!(catalog.aircraft[0].dir, "Plane");
        assert!(
            catalog.skipped.iter().any(|s| s.starts_with("Tools:")),
            "skipped folders are reported: {:?}",
            catalog.skipped
        );
    }

    #[test]
    fn previews_follow_fg_order_previews_then_splash_texture_then_folder_then_thumbnail() {
        let temp = Temp::new("previews");
        // 1. declared previews win
        temp.png("A/gui/splash/one.png");
        temp.file(
            "A/A-set.xml",
            &set(
                "A",
                "    <previews>\n      <preview>\n        <splash type=\"bool\">true</splash>\n        <path>gui/splash/one.png</path>\n      </preview>\n    </previews>",
            ),
        );
        // 2. legacy splash-texture list, with the `Aircraft/<dir>/` prefix
        temp.png("B/Splash/splash b.png");
        temp.png("B/Splash/splash a.png");
        temp.file(
            "B/B-set.xml",
            &set(
                "B",
                "    <startup>\n      <splash-texture>Aircraft/B/Splash/splash b.png</splash-texture>\n      <splash-texture>Aircraft/B/Splash/missing.png</splash-texture>\n    </startup>",
            ),
        );
        // 3. any image in Splash/, sorted
        temp.png("C/Splash/z.png");
        temp.png("C/Splash/a.png");
        temp.file("C/C-set.xml", &set("C", ""));
        // 4. thumbnail.jpg
        temp.png("D/thumbnail.jpg");
        temp.file("D/D-set.xml", &set("D", ""));
        // 5. nothing at all
        temp.file("E/E-set.xml", &set("E", ""));

        let catalog = scan(&temp.0);
        let previews = |dir: &str| {
            let model = catalog
                .aircraft
                .iter()
                .find(|m| m.dir == dir)
                .unwrap_or_else(|| panic!("{dir}"));
            model.variants[0].previews.clone()
        };
        assert_eq!(previews("A"), vec![temp.0.join("A/gui/splash/one.png")]);
        assert_eq!(
            previews("B"),
            vec![temp.0.join("B/Splash/splash b.png")],
            "legacy list is kept in declaration order, missing entries dropped"
        );
        assert_eq!(
            previews("C"),
            vec![temp.0.join("C/Splash/a.png"), temp.0.join("C/Splash/z.png")],
            "Splash/ folder is sorted"
        );
        assert_eq!(previews("D"), vec![temp.0.join("D/thumbnail.jpg")]);
        assert!(previews("E").is_empty(), "no preview, no invention");
    }

    #[test]
    fn variants_are_told_apart_and_ordered_parent_first() {
        let temp = Temp::new("variants");
        temp.png("J/gui/splash/ge.png");
        temp.png("J/gui/splash/pw.png");
        let preview = |file: &str| {
            format!("    <previews><preview><path>gui/splash/{file}</path></preview></previews>")
        };
        temp.file(
            "J/J-set.xml",
            &set(
                "Jet (GE)",
                &format!(
                    "{}{}",
                    preview("ge.png"),
                    "    <primary-set type=\"bool\">true</primary-set>"
                ),
            ),
        );
        temp.file(
            "J/J-pw-set.xml",
            &set(
                "Jet (PW)",
                &format!("{}{}", preview("pw.png"), "    <variant-of>J</variant-of>"),
            ),
        );
        let catalog = scan(&temp.0);
        let model = &catalog.aircraft[0];
        assert_eq!(model.dir, "J");
        assert_eq!(model.title, "Jet (GE)", "the family root names the folder");
        let sets: Vec<&str> = model.variants.iter().map(|v| v.set.as_str()).collect();
        assert_eq!(sets, vec!["J", "J-pw"], "root first, then its variants");
        assert!(model.variants[0].primary);
        assert_eq!(model.variants[1].variant_of.as_deref(), Some("J"));
        assert_eq!(model.variants[1].title, "Jet (PW)");
        // one image per variant, as the data declares them
        assert_eq!(
            model.variants[0].previews,
            vec![temp.0.join("J/gui/splash/ge.png")]
        );
        assert_eq!(
            model.variants[1].previews,
            vec![temp.0.join("J/gui/splash/pw.png")]
        );
    }

    #[test]
    fn exclude_from_gui_is_carried_as_data() {
        let temp = Temp::new("excluded");
        temp.file(
            "H/H-set.xml",
            &set(
                "Hidden",
                "    <exclude-from-gui type=\"bool\">true</exclude-from-gui>",
            ),
        );
        let catalog = scan(&temp.0);
        assert!(catalog.aircraft[0].variants[0].excluded);
    }

    #[test]
    fn thumbs_are_generated_once_and_reused() {
        let temp = Temp::new("thumbs");
        temp.png("T/Splash/splash.png");
        temp.file("T/T-set.xml", &set("T", ""));
        let cache = temp.0.join("cache");
        let mut catalog = scan(&temp.0);
        let (generated, failed) = ensure_thumbs(&mut catalog, &cache);
        assert_eq!((generated, failed), (1, 0));
        let thumb = catalog.aircraft[0].variants[0]
            .thumb
            .clone()
            .expect("thumb");
        assert!(thumb.is_file());
        assert_eq!(
            catalog.aircraft[0].thumb.as_ref(),
            Some(&thumb),
            "model uses the root variant's image"
        );
        // second pass: nothing to do
        let mut again = scan(&temp.0);
        assert_eq!(ensure_thumbs(&mut again, &cache), (0, 0));
        assert_eq!(again.aircraft[0].variants[0].thumb.as_ref(), Some(&thumb));
    }

    #[test]
    fn airplanes_json_round_trips() {
        let temp = Temp::new("json");
        temp.png("M/gui/splash/m.png");
        temp.file("M/M-set.xml", &set("Model", ""));
        let mut catalog = scan(&temp.0);
        ensure_thumbs(&mut catalog, &temp.0.join("cache"));
        let path = temp.0.join("cache/airplanes.json");
        save(&catalog, &path).expect("save");
        let text = std::fs::read_to_string(&path).expect("read");
        let back: Catalog = serde_json::from_str(&text).expect("parse");
        assert_eq!(back.version, VERSION);
        assert_eq!(back.root, catalog.root);
        assert_eq!(back.aircraft[0].dir, "M");
        assert_eq!(back.aircraft[0].variants[0].set, "M");
        assert_eq!(
            back.aircraft[0].variants[0].thumb,
            catalog.aircraft[0].variants[0].thumb
        );
        assert!(
            text.contains("\"generated\""),
            "a readable timestamp is written"
        );
    }

    #[test]
    fn iso8601_is_utc() {
        assert_eq!(iso8601(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            iso8601(UNIX_EPOCH + std::time::Duration::from_secs(1_767_000_000)),
            "2025-12-29T09:20:00Z"
        );
    }
}

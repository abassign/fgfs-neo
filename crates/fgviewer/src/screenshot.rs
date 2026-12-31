//! # Mechanism: F3 screenshot destination, chooser and file naming
//!
//! F3 saves the current frame (scene + HUD) to a PNG. The first time — and again
//! on **Shift+F3** — a folder chooser (`zenity`, `kdialog` or `yad`) asks where
//! the images go; the folder is remembered in
//! `~/.config/fgfs-renderer/launcher-memory.json` under `screenshot_dir`, the
//! same parameters file the launcher owns. Afterwards F3 saves without asking.
//!
//! Contract:
//! * `ensure_dir(current, ask)` reads `screenshot_dir` from the memory file when
//!   `current` is `None`; if it is still missing or `ask` is true it opens the
//!   dialog, stores the chosen folder in the memory file (merging, never
//!   rewriting the other fields) and returns it. Cancel returns `None` and
//!   leaves the old value untouched.
//! * `capture(renderer, groups, camera, hud, dir)` renders the same camera and
//!   draw groups offscreen with the HUD overlay, then writes
//!   `<dir>/fgviewer-YYYYMMDD-HHMMSS.png` (with `-01`, `-02`, … on collisions).
//! * Memory is written atomically (temp file + rename) so the launcher can read
//!   it while the viewer runs.
//!
//! Verified by: `the_directory_round_trips_in_the_memory_file` (preserves the
//! other fields), `screenshot_names_do_not_collide`.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

use fg_render::hud::Hud;
use fg_render::{Camera, DrawGroup, Renderer};

/// `~/.config/fgfs-renderer/launcher-memory.json` (XDG_CONFIG_HOME honoured).
pub fn memory_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("fgfs-renderer").join("launcher-memory.json"))
}

/// Expand a leading `~/` against `$HOME` (the launcher writes plain paths, but
/// a hand-edited memory file may use the tilde).
fn expand_tilde(text: &str) -> PathBuf {
    if let Some(rest) = text.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(text)
}

/// The saved screenshot folder from a memory file, if present.
pub fn saved_dir_from(path: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let dir = value.get("screenshot_dir")?.as_str()?.trim();
    (!dir.is_empty()).then(|| expand_tilde(dir))
}

/// The saved screenshot folder from the launcher memory file.
pub fn saved_dir() -> Option<PathBuf> {
    memory_path().and_then(|path| saved_dir_from(&path))
}

/// Write `screenshot_dir` into a memory file, keeping every other field.
pub fn store_dir_at(path: &Path, dir: &Path) -> anyhow::Result<()> {
    let mut value: serde_json::Value = match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("{}: invalid JSON", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let Some(object) = value.as_object_mut() else {
        bail!("{}: root is not an object", path.display());
    };
    object.insert(
        "screenshot_dir".into(),
        serde_json::Value::String(dir.display().to_string()),
    );
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(&value).context("serialising screenshot_dir")?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, format!("{text}\n"))
        .with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

/// Write `screenshot_dir` into the launcher memory file.
pub fn store_dir(dir: &Path) -> anyhow::Result<()> {
    let path = memory_path()
        .ok_or_else(|| anyhow::anyhow!("no config directory (HOME/XDG_CONFIG_HOME)"))?;
    store_dir_at(&path, dir)
}

/// Ask for a folder with the first available dialog tool. `None` = cancelled
/// or no dialog tool installed.
pub fn choose_dir(current: Option<&Path>) -> Option<PathBuf> {
    let start = current
        .map(|p| p.display().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOME").ok())
        .unwrap_or_else(|| ".".into());
    let title = "fgviewer — screenshot folder";
    let slash = format!("{}/", start.trim_end_matches('/'));
    let attempts: Vec<(&str, Vec<String>)> = vec![
        (
            "zenity",
            vec![
                "--file-selection".into(),
                "--directory".into(),
                format!("--title={title}"),
                format!("--filename={slash}"),
            ],
        ),
        (
            "kdialog",
            vec![
                "--getexistingdirectory".into(),
                start.clone(),
                "--title".into(),
                title.into(),
            ],
        ),
        (
            "yad",
            vec![
                "--file".into(),
                "--directory".into(),
                format!("--title={title}"),
                format!("--filename={slash}"),
            ],
        ),
    ];
    for (program, args) in attempts {
        match Command::new(program).args(&args).output() {
            Ok(output) => {
                if !output.status.success() {
                    return None; // cancelled
                }
                let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if text.is_empty() {
                    return None;
                }
                return Some(expand_tilde(&text));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                log::warn!("screenshot: {program}: {e}");
                continue;
            }
        }
    }
    log::warn!("screenshot: no folder chooser (zenity, kdialog or yad) found");
    None
}

/// Resolve the screenshot folder: `current`, the memory file, or a dialog.
/// `ask` forces the dialog (Shift+F3). The chosen folder is persisted.
pub fn ensure_dir(current: &mut Option<PathBuf>, ask: bool) -> Option<PathBuf> {
    if current.is_none() {
        *current = saved_dir();
    }
    if ask || current.is_none() {
        let chosen = choose_dir(current.as_deref())?;
        if let Err(e) = store_dir(&chosen) {
            log::warn!("screenshot: saving the folder in launcher-memory.json failed: {e:#}");
        }
        log::info!("screenshot folder: {}", chosen.display());
        *current = Some(chosen);
    }
    current.clone()
}

/// Unique PNG path in `dir` for the given UTC instant.
pub fn next_path(dir: &Path, now_secs: i64) -> PathBuf {
    let (y, mo, d, h, mi, s) = crate::clock::civil_from_unix(now_secs);
    let base = format!("fgviewer-{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}");
    for n in 0..1000 {
        let name = if n == 0 {
            format!("{base}.png")
        } else {
            format!("{base}-{n:02}.png")
        };
        let path = dir.join(name);
        if !path.exists() {
            return path;
        }
    }
    dir.join(format!("{base}-999.png"))
}

/// Render the current frame offscreen (same camera, groups and HUD) and save it.
pub fn capture(
    renderer: &Renderer,
    groups: &[DrawGroup<'_>],
    camera: &Camera,
    hud: &Hud,
    dir: &Path,
) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let rgba = renderer.render_groups_rgba_hud(groups, camera, hud)?;
    let path = next_path(dir, crate::clock::now_utc_secs());
    renderer.save_rgba(&rgba, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fgscreenshot-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_directory_round_trips_in_the_memory_file() {
        let dir = temp_dir("memory");
        let memory = dir.join("launcher-memory.json");
        std::fs::write(
            &memory,
            r#"{"aircraft":"G91-R1B_HD/G91-R1B","options":{"full":true}}"#,
        )
        .unwrap();
        let shots = dir.join("shots");
        store_dir_at(&memory, &shots).unwrap();
        assert_eq!(saved_dir_from(&memory), Some(shots.clone()));
        // The launcher's fields are preserved.
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&memory).unwrap()).unwrap();
        assert_eq!(value["aircraft"], "G91-R1B_HD/G91-R1B");
        assert_eq!(value["options"]["full"], true);
        // Missing or corrupt memory: no saved folder, no panic.
        assert_eq!(saved_dir_from(&dir.join("missing.json")), None);
        std::fs::write(&memory, "not json").unwrap();
        assert_eq!(saved_dir_from(&memory), None);
        assert!(store_dir_at(&memory, &shots).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn screenshot_names_do_not_collide() {
        let dir = temp_dir("names");
        let secs = crate::clock::unix_from_civil(2026, 12, 29, 17, 4, 5);
        let first = next_path(&dir, secs);
        assert_eq!(
            first.file_name().unwrap().to_str().unwrap(),
            "fgviewer-20261229-170405.png"
        );
        std::fs::write(&first, b"x").unwrap();
        let second = next_path(&dir, secs);
        assert_eq!(
            second.file_name().unwrap().to_str().unwrap(),
            "fgviewer-20261229-170405-01.png"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

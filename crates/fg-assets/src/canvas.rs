//! Superfici disegnate da una **Canvas** (pannelli strumenti, collimatori).
//!
//! In FG questi oggetti non hanno una texture nel `.ac`: il loro contenuto lo
//! dipinge una Canvas Nasal (`canvas.new(...)` + `addPlacement({"node": …})`).
//! Il nostro interprete non ha il motore Canvas, quindi l'oggetto resta con il
//! materiale del modello e appare **bianco** (il collimatore SFOM-83A del G91 è
//! esattamente questo caso, C89).
//!
//! Invece di indovinare per-aereo, si legge il **dato dell'aereo**: quali nodi
//! ricevono una Canvas e con che colore di sfondo (`setColorBackground`). Il
//! renderer li disegna come vetro con quell'alpha (o li nasconde), che è molto
//! più vicino a FG di un rettangolo bianco.

use std::path::Path;

/// Un'immagine disegnata dentro la Canvas (`createChild("image")` +
/// `setFile`/`setTranslation`/`setSize`).
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasLayer {
    pub file: String,
    pub translation: [f32; 2],
    pub size: [f32; 2],
}

/// Una superficie gestita da Canvas: nome dell'oggetto, sfondo, dimensione e
/// livelli immagine (C96).
#[derive(Clone, Debug, PartialEq)]
pub struct CanvasPlacement {
    pub object: String,
    /// `setColorBackground(r, g, b, a)` della Canvas (default: vetro scuro 20%).
    pub background: [f32; 4],
    /// `canvas.new({... "size": [w, h]})`
    pub size: [u32; 2],
    pub layers: Vec<CanvasLayer>,
}

/// Cerca gli `addPlacement` negli script Nasal dell'aereo.
///
/// Non è un parser Nasal: si cercano gli idiomi documentati di FG
/// (`addPlacement({"node": "NOME"})` e `setColorBackground(a, b, c, d)`), che è
/// quanto serve per sapere *quali* superfici sono Canvas.
pub fn scan_aircraft(aircraft_dir: &Path) -> Vec<CanvasPlacement> {
    // Gli script degli strumenti non stanno solo in `Nasal/`: il collimatore
    // SFOM-83A vive in `Models/Parts/Canopy/Gauges/SFOM_83A/`. Si esplora tutto
    // l'albero dell'aereo (solo `.nas`, è piccolo).
    let mut files = Vec::new();
    collect_nasal(aircraft_dir, &mut files);
    let mut out: Vec<CanvasPlacement> = Vec::new();
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let background = last_background(&text).unwrap_or([0.0, 0.1, 0.0, 0.2]);
        let size = canvas_size(&text).unwrap_or([512, 512]);
        let mut vars = string_vars(&text);
        // `sfom83A_path = "Aircraft/…/Cross.png"` → il `setFile` può usare la
        // variabile, non la stringa (è il caso reale del G91).
        let layers = image_layers(&text, &mut vars);
        for object in placement_nodes(&text) {
            match out.iter_mut().find(|p| p.object == object) {
                Some(existing) => {
                    existing.background = background;
                    existing.size = size;
                    if !layers.is_empty() {
                        existing.layers = layers.clone();
                    }
                }
                None => out.push(CanvasPlacement {
                    object,
                    background,
                    size,
                    layers: layers.clone(),
                }),
            }
        }
    }
    out.sort_by(|a, b| a.object.cmp(&b.object));
    out
}

fn collect_nasal(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_nasal(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("nas") {
            out.push(path);
        }
    }
}

/// `addPlacement({"node": "NOME"})` → NOME.
fn placement_nodes(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for chunk in text.split("addPlacement").skip(1) {
        let Some(node_at) = chunk.find("\"node\"") else {
            continue;
        };
        let rest = &chunk[node_at + 6..];
        let Some(colon) = rest.find(':') else {
            continue;
        };
        let rest = rest[colon + 1..].trim_start();
        // solo un valore **quotato** è un nome di oggetto: `"node": node}` (una
        // variabile Nasal) non lo è, e non va preso per un nome.
        let Some(rest) = rest.strip_prefix('"') else {
            continue;
        };
        if let Some(end) = rest.find('"') {
            let name = rest[..end].trim();
            if !name.is_empty() && !name.contains(' ') {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// `canvas.new({... "size": [w, h]})`.
fn canvas_size(text: &str) -> Option<[u32; 2]> {
    let at = text.find("\"size\"")?;
    let rest = &text[at..];
    let open = rest.find('[')?;
    let close = rest[open..].find(']')?;
    let numbers: Vec<u32> = rest[open + 1..open + close]
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    (numbers.len() == 2).then(|| [numbers[0], numbers[1]])
}

/// `createChild("image") ... setFile/setTranslation/setSize` nello stesso
/// statement (fino al `;`).
fn image_layers(
    text: &str,
    vars: &mut std::collections::HashMap<String, String>,
) -> Vec<CanvasLayer> {
    let mut out = Vec::new();
    for chunk in text.split("createChild(\"image\")").skip(1) {
        let statement = chunk.split(';').next().unwrap_or(chunk);
        let Some(file) = call_string(statement, "setFile", vars) else {
            continue;
        };
        // il file può essere una variabile: in quel caso non lo sappiamo
        if !file.contains('/') {
            continue;
        }
        let translation = call_numbers(statement, "setTranslation").unwrap_or([0.0, 0.0]);
        let size = call_numbers(statement, "setSize").unwrap_or([0.0, 0.0]);
        out.push(CanvasLayer {
            file,
            translation: [translation[0], translation[1]],
            size: [size[0], size[1]],
        });
    }
    out
}

/// `.setFile("...")` o `.setFile(variabile)` → stringa (risolve le variabili).
fn call_string(
    text: &str,
    name: &str,
    vars: &mut std::collections::HashMap<String, String>,
) -> Option<String> {
    let at = text.find(&format!(".{name}("))?;
    let rest = text[at + name.len() + 2..].trim_start();
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find('"')?;
        return Some(quoted[..end].to_string());
    }
    let end = rest.find(')')?;
    let token = rest[..end].trim();
    vars.get(token).cloned()
}

/// Assegnazioni `nome = "stringa"` del file (per risolvere `setFile(var)`).
fn string_vars(text: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for line in text.lines() {
        let Some((left, right)) = line.split_once('=') else {
            continue;
        };
        let name = left
            .trim()
            .trim_start_matches("var ")
            .split_whitespace()
            .last()
            .unwrap_or_default();
        let right = right.trim();
        if !right.starts_with('"') {
            continue;
        }
        if let Some(end) = right[1..].find('"') {
            map.insert(name.to_string(), right[1..1 + end].to_string());
        }
    }
    map
}

/// `.setSize(384,384)` / `.setTranslation(0,0)` → due numeri.
fn call_numbers(text: &str, name: &str) -> Option<[f32; 2]> {
    let at = text.find(&format!(".{name}("))?;
    let rest = &text[at + name.len() + 2..];
    let close = rest.find(')')?;
    let numbers: Vec<f32> = rest[..close]
        .split(',')
        .filter_map(|v| v.trim().parse().ok())
        .collect();
    (numbers.len() >= 2).then(|| [numbers[0], numbers[1]])
}

/// Ultimo `setColorBackground(r, g, b, a)` del file.
fn last_background(text: &str) -> Option<[f32; 4]> {
    let mut last = None;
    for chunk in text.split("setColorBackground").skip(1) {
        let Some(open) = chunk.find('(') else {
            continue;
        };
        let Some(close) = chunk[open..].find(')') else {
            continue;
        };
        let args: Vec<f32> = chunk[open + 1..open + close]
            .split(',')
            .filter_map(|v| v.trim().parse().ok())
            .collect();
        if args.len() == 4 {
            last = Some([args[0], args[1], args[2], args[3]]);
        }
    }
    last
}

/// Compone il PNG della Canvas (sfondo + immagini scalate/traslate) e lo
/// restituisce dal percorso indicato. `root` è la cartella dell'aereo.
pub fn compose(
    root: &Path,
    cache_dir: &Path,
    placement: &CanvasPlacement,
) -> anyhow::Result<std::path::PathBuf> {
    let [w, h] = placement.size;
    let bg = placement.background;
    let mut key = format!("{:?}|{:?}|{w}x{h}", placement.object, bg);
    for layer in &placement.layers {
        key.push_str(&format!(
            "|{}:{:?}:{:?}",
            layer.file, layer.translation, layer.size
        ));
    }
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in key.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let out = cache_dir.join(format!("{hash:016x}.png"));
    if out.is_file() {
        return Ok(out);
    }
    let mut canvas = image::RgbaImage::from_pixel(
        w.max(1),
        h.max(1),
        image::Rgba([
            (bg[0].clamp(0.0, 1.0) * 255.0) as u8,
            (bg[1].clamp(0.0, 1.0) * 255.0) as u8,
            (bg[2].clamp(0.0, 1.0) * 255.0) as u8,
            (bg[3].clamp(0.0, 1.0) * 255.0) as u8,
        ]),
    );
    for layer in &placement.layers {
        let Some(path) = resolve(root, &layer.file) else {
            log::warn!("canvas: immagine non trovata {}", layer.file);
            continue;
        };
        let Ok(img) = image::open(&path) else {
            log::warn!("canvas: immagine illeggibile {}", path.display());
            continue;
        };
        let mut img = img.to_rgba8();
        let (lw, lh) = (layer.size[0].max(1.0) as u32, layer.size[1].max(1.0) as u32);
        img = image::imageops::resize(&img, lw, lh, image::imageops::FilterType::Triangle);
        let x = layer.translation[0] as i64;
        let y = layer.translation[1] as i64;
        for (sx, sy, px) in img.enumerate_pixels() {
            let (dx, dy) = (x + i64::from(sx), y + i64::from(sy));
            if dx < 0 || dy < 0 || dx >= i64::from(w) || dy >= i64::from(h) {
                continue;
            }
            let a = f32::from(px[3]) / 255.0;
            if a <= 0.0 {
                continue;
            }
            let dst = canvas.get_pixel_mut(dx as u32, dy as u32);
            *dst = image::Rgba([
                (f32::from(px[0]) * a + f32::from(dst[0]) * (1.0 - a)).round() as u8,
                (f32::from(px[1]) * a + f32::from(dst[1]) * (1.0 - a)).round() as u8,
                (f32::from(px[2]) * a + f32::from(dst[2]) * (1.0 - a)).round() as u8,
                dst[3].max(px[3]),
            ]);
        }
    }
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    canvas
        .save(&out)
        .map_err(|e| anyhow::anyhow!("scrittura {}: {e}", out.display()))?;
    log::info!(
        "canvas: {} ({}x{}, {} livelli) per l'oggetto {}",
        out.display(),
        w,
        h,
        placement.layers.len(),
        placement.object
    );
    Ok(out)
}

/// Risolve un percorso FG (`Aircraft/<nome>/…`) nella cartella dell'aereo.
fn resolve(root: &Path, fg_path: &str) -> Option<std::path::PathBuf> {
    let normalized = fg_path.replace('\\', "/");
    let tail = normalized
        .strip_prefix("Aircraft/")
        .and_then(|rest| rest.split_once('/').map(|(_, tail)| tail.to_string()))
        .unwrap_or_else(|| normalized.trim_start_matches('/').to_string());
    let candidate = root.join(tail);
    candidate.is_file().then_some(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_canvas_placements_and_background() {
        let dir = std::env::temp_dir().join(format!("fgcanvas-{}", std::process::id()));
        let nasal = dir.join("Nasal");
        std::fs::create_dir_all(&nasal).unwrap();
        // Forma reale di `SFOM_83A_01.nas` (G91).
        std::fs::write(
            nasal.join("SFOM_83A_01.nas"),
            r#"
            sfom83A_canvas = canvas.new({"name": "SFOM83A"});
            sfom83A_canvas.addPlacement({"node": "Collimator_glass_TargetDOWN"});
            sfom83A_canvas.setColorBackground(0.0, 0.1, 0.0, 0.2);
            sfom83A_root = sfom83A_canvas.createGroup();
            sfom83A_path = "Aircraft/X/Cross.png";
            sfom83A_child = sfom83A_root.createChild("image")
                    .setFile(sfom83A_path)
                    .setTranslation(0,0)
                    .setSize(384,384);
            "#,
        )
        .unwrap();
        std::fs::write(
            nasal.join("other.nas"),
            "c.addPlacement({ \"node\" : \"Screen_panel\" });\n",
        )
        .unwrap();
        let placements = scan_aircraft(&dir);
        assert_eq!(placements.len(), 2);
        let collimator = placements
            .iter()
            .find(|p| p.object == "Collimator_glass_TargetDOWN")
            .expect("collimatore");
        assert_eq!(collimator.background, [0.0, 0.1, 0.0, 0.2]);
        assert!(placements.iter().any(|p| p.object == "Screen_panel"));
        assert_eq!(collimator.size, [512, 512]);
        // la croce è dichiarata via variabile: `setFile(sfom83A_path)`
        assert_eq!(collimator.layers.len(), 1, "un livello immagine");
        assert!(
            collimator.layers[0].file.ends_with("Cross.png"),
            "{:?}",
            collimator.layers[0]
        );
        assert_eq!(collimator.layers[0].size, [384.0, 384.0]);
        assert_eq!(collimator.layers[0].translation, [0.0, 0.0]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

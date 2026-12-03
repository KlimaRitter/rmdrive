//! Page templates (lines, grids, dots, ...) behind notebook pages.
//!
//! The tablet's templates live on the tablet, not in the cloud, and are
//! reMarkable's own work, so rM Drive doesn't ship them.  Instead:
//!   - templates stored in the cloud (reMarkable Methods) are used;
//!   - a template file of the same name in a templates folder
//!     (~/.local/share/rmdrive/templates) is used, in the `.template`,
//!     `.svg` or `.png` format;
//!   - otherwise the common kinds (lined, grid, dotted, checklist, with or
//!     without a margin) are drawn as simple patterns with the tablet's
//!     spacing; anything else is left blank.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;

use super::canvas::{Canvas, Image};
use super::template_format;

const PAGE_W: f64 = 1404.0;
const PAGE_H: f64 = 1872.0;
/// The tablet lays its templates out from a square "paper" area centred on
/// the page; this is its left edge, from the left edge of the page.
const PAPER_X: f64 = PAGE_W / 2.0 - PAGE_H / 2.0;
const MARGIN_X: f64 = 478.0;
const CHECKLIST_ROW: f64 = 97.4;
const CHECKLIST_TOP: f64 = 270.0;
const CHECKLIST_BOX: f64 = 55.0;
const CHECKLIST_BOX_X: f64 = 86.0;
const CHECKLIST_LINE_X: f64 = 211.0;
const CHECKLIST_DEADLINE_Y: f64 = 192.0;

#[derive(Clone, Copy, Debug)]
enum Dir {
    Down,
    Up,
    Both,
    Right,
}

#[derive(Clone, Debug)]
enum Layer {
    /// spacing, first y, direction, left end
    HLines(f64, f64, Dir, f64),
    /// spacing, first x, direction, top, bottom
    VLines(f64, f64, Dir, f64, Option<f64>),
    VLine(f64),
    Line(f64, f64, f64, f64),
    /// spacing, first x, first y, direction of rows
    Dots(f64, f64, f64, Dir),
    Checklist,
}

fn builtin(name: &str) -> Option<Vec<Layer>> {
    use Dir::*;
    use Layer::*;
    Some(match name {
        "P Lines small" => vec![HLines(52.0, 0.0, Down, 0.0)],
        "P Lines medium" => vec![HLines(78.7, 177.8, Down, 0.0)],
        "P Lines large" => vec![HLines(97.0, 162.0, Down, 0.0)],
        "P Lined heading" => vec![Line(218.0, 187.0, PAGE_W - 218.0, 187.0), HLines(78.7, 287.0, Down, 0.0)],
        "P Lined top" => vec![HLines(78.7, 1024.0, Up, 0.0)],
        "P Lined bottom" => vec![HLines(78.7, 1005.0, Down, 0.0)],
        "P Margin small" => vec![HLines(52.0, 154.0, Down, 0.0), VLine(PAPER_X + 478.0)],
        "P Margin medium" => vec![HLines(78.7, 177.8, Down, 0.0), VLine(PAPER_X + 478.0)],
        "P Margin large" => vec![HLines(97.0, 162.0, Down, 0.0), VLine(PAPER_X + 478.0)],
        "P Grid small" => vec![HLines(52.0, 0.0, Both, 0.0), VLines(52.0, PAPER_X - 25.0, Both, 0.0, None)],
        "P Grid medium" => vec![HLines(78.3, 0.0, Both, 0.0), VLines(78.3, PAPER_X, Both, 0.0, None)],
        "P Grid large" => vec![HLines(104.0, 0.0, Both, 0.0), VLines(104.0, PAPER_X - 78.0, Both, 0.0, None)],
        "P Grid margin med" => {
            vec![HLines(78.3, 0.0, Both, PAPER_X + 469.0), VLines(78.3, PAPER_X + 469.0, Right, 0.0, None)]
        }
        "P Grid margin large" => {
            vec![HLines(104.0, 0.0, Both, PAPER_X + 497.0), VLines(104.0, PAPER_X + 497.0, Right, 0.0, None)]
        }
        "P Grid top" => vec![HLines(78.3, 939.0, Up, 0.0), VLines(78.3, PAPER_X, Both, 0.0, Some(939.0))],
        "P Grid bottom" => vec![HLines(78.3, 1010.0, Down, 0.0), VLines(78.3, PAPER_X, Both, 1010.0, None)],
        "P Dots S" => vec![Dots(42.5, PAPER_X - 21.0, 0.0, Both)],
        "P Dots large" => vec![Dots(78.0, PAPER_X - 3.0, 0.0, Both)],
        "P Dots S top" => vec![Dots(42.5, PAPER_X - 21.0, 977.5, Up)],
        "P Dots S bottom" => vec![Dots(42.5, PAPER_X - 21.0, 978.0, Down)],
        "P US College" => vec![HLines(62.0, 176.0, Down, 0.0), VLine(PAPER_X + 464.0), VLine(PAPER_X + 474.0)],
        "P US Legal" => vec![HLines(56.5, 186.0, Down, 0.0), VLine(PAPER_X + 440.0), VLine(PAPER_X + 450.0)],
        "P Checklist" => vec![Checklist],
        _ => return None,
    })
}

pub fn template_dirs() -> Vec<PathBuf> {
    let data = crate::paths::data_home();
    vec![data.join("rmdrive/templates"), data.join("rmfuse/templates"), data.join("rmrl/templates")]
}

/// {page id: template name} for a document's pages.
pub fn page_templates(doc_id: &str, files: &HashMap<String, Vec<u8>>) -> HashMap<String, String> {
    let content: Value = files
        .get(&format!("{doc_id}.content"))
        .and_then(|d| serde_json::from_slice(d).ok())
        .unwrap_or(Value::Null);
    let mut result = HashMap::new();
    if let Some(cpages) = content.get("cPages").filter(|c| c.is_object()) {
        for page in cpages.get("pages").and_then(Value::as_array).into_iter().flatten() {
            let t = page.get("template");
            let t = t.and_then(|t| if t.is_object() { t.get("value") } else { Some(t) });
            if let (Some(Value::String(t)), Some(Value::String(id))) = (t, page.get("id")) {
                if !t.is_empty() {
                    result.insert(id.clone(), t.clone());
                }
            }
        }
        if !result.is_empty() {
            return result;
        }
    }
    // Older documents: one template name per line in .pagedata
    let pagedata = files.get(&format!("{doc_id}.pagedata")).map(|d| String::from_utf8_lossy(d).into_owned()).unwrap_or_default();
    let names: Vec<&str> = pagedata.lines().collect();
    for (i, id) in content.get("pages").and_then(Value::as_array).into_iter().flatten().enumerate() {
        if let (Some(name), Some(id)) = (names.get(i), id.as_str()) {
            if !name.trim().is_empty() {
                result.insert(id.to_string(), name.trim().to_string());
            }
        }
    }
    result
}

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Lines,
    Grid,
    Dots,
    Checklist,
}

/// (kind, size, margin) for a template name, or None if we can't draw it.
fn describe(name: &str) -> Option<(Shape, &'static str, bool)> {
    let lower = name.to_lowercase();
    let mut words: Vec<&str> = lower.split(|c: char| !c.is_ascii_lowercase()).filter(|w| !w.is_empty()).collect();
    if words.first().is_some_and(|w| *w == "p" || *w == "ls") {
        words.remove(0);
    }
    if words.is_empty() || words.join(" ") == "blank" {
        return None;
    }
    let has = |w: &str| words.contains(&w);
    let kind = if has("checklist") || has("todo") || has("check") {
        Shape::Checklist
    } else if words.iter().any(|w| w.starts_with("dot")) {
        Shape::Dots
    } else if has("grid") || has("squared") || has("squares") {
        Shape::Grid
    } else if words.iter().any(|w| ["lines", "lined", "line", "ruled", "margin"].contains(w)) {
        Shape::Lines
    } else {
        return None;
    };
    let mut size = "medium";
    for w in &words {
        if ["small", "s", "narrow"].contains(w) {
            size = "small";
        } else if ["large", "l", "wide", "big"].contains(w) {
            size = "large";
        }
    }
    Some((kind, size, has("margin")))
}

fn guess_layers(name: &str) -> Option<Vec<Layer>> {
    let (kind, size, margin) = describe(name)?;
    if name.starts_with("LS ") {
        return None;
    }
    let pick = |s: [(f64, f64); 3]| match size {
        "small" => s[0],
        "large" => s[2],
        _ => s[1],
    };
    let mut layers = match kind {
        Shape::Lines => {
            let (step, top) = pick([(52.0, 0.0), (78.7, 177.8), (97.0, 162.0)]);
            vec![Layer::HLines(step, top, Dir::Down, 0.0)]
        }
        Shape::Grid => {
            let (step, off) = pick([(52.0, -25.0), (78.3, 0.0), (104.0, -78.0)]);
            vec![Layer::HLines(step, 0.0, Dir::Both, 0.0), Layer::VLines(step, PAPER_X + off, Dir::Both, 0.0, None)]
        }
        Shape::Dots => {
            let (step, off) = pick([(42.5, -21.0), (78.0, -1.0), (78.0, -1.0)]);
            vec![Layer::Dots(step, PAPER_X + off, 0.0, Dir::Both)]
        }
        Shape::Checklist => vec![Layer::Checklist],
    };
    if margin {
        layers.push(Layer::VLine(PAPER_X + MARGIN_X));
    }
    Some(layers)
}

pub fn find_template_file(name: &str) -> Option<PathBuf> {
    for folder in template_dirs() {
        for ext in [".template", ".svg", ".png"] {
            let p = folder.join(format!("{name}{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Changes whenever template files are added, removed or changed.
pub fn local_fingerprint() -> Vec<(String, f64)> {
    let mut result = Vec::new();
    for folder in template_dirs() {
        let Ok(dir) = std::fs::read_dir(folder) else { continue };
        let mut entries: Vec<_> = dir.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let mtime = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            result.push((e.file_name().to_string_lossy().into_owned(), mtime));
        }
    }
    result
}

fn draw_definition(c: &mut Canvas, def: &Value, width_px: f64, height_px: f64, alpha: f64) -> Result<(), String> {
    c.save();
    c.translate(-width_px / 2.0, 0.0); // .template files start at the left
    let r = template_format::draw(c, def, PAGE_W, PAGE_H, height_px.max(PAGE_H), alpha);
    c.restore();
    r.map_err(|e| e.0)
}

/// Draw template `name` on the canvas, which is already transformed to
/// screen pixels with the origin at the top centre of the page (y down).
pub fn draw(c: &mut Canvas, name: &str, width_px: f64, height_px: f64, alpha: f64, cloud: &HashMap<String, Value>) -> bool {
    if name.is_empty() || alpha <= 0.0 {
        return false;
    }
    if let Some(def) = cloud.get(name) {
        match draw_definition(c, def, width_px, height_px, alpha) {
            Ok(()) => return true,
            Err(e) => log::warn!("Could not draw template {name:?} from the cloud: {e}"),
        }
    }
    if let Some(path) = find_template_file(name) {
        let result = if path.extension().is_some_and(|e| e == "template") {
            std::fs::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|d| serde_json::from_slice::<Value>(&d).map_err(|e| e.to_string()))
                .and_then(|def| {
                    if def.get("items").is_some_and(Value::is_array) {
                        draw_definition(c, &def, width_px, height_px, alpha)
                    } else {
                        Err("not a template".into())
                    }
                })
        } else {
            draw_file(c, &path, width_px, height_px, alpha)
        };
        match result {
            Ok(()) => return true,
            Err(e) => log::warn!("Could not draw template file {}: {e}", path.display()),
        }
    }
    let Some(layers) = builtin(name).or_else(|| guess_layers(name)) else {
        if !name.eq_ignore_ascii_case("blank") {
            log::debug!("Template {name:?} unknown; leaving the page blank");
        }
        return false;
    };
    c.save();
    c.translate(-width_px / 2.0, 0.0); // Layouts are measured from the left edge
    c.stroke_rgb(0.0, 0.0, 0.0);
    c.fill_rgb(0.0, 0.0, 0.0);
    c.stroke_alpha(alpha);
    c.fill_alpha(alpha);
    c.line_width(1.5);
    for layer in &layers {
        draw_layer(c, layer, width_px, height_px);
    }
    c.restore();
    true
}

/// Positions from `start` in steps, going down/right, up or both ways.
fn steps(start: f64, step: f64, dir: Dir, low: f64, high: f64) -> Vec<f64> {
    let mut first = start;
    if matches!(dir, Dir::Up | Dir::Both) {
        first = start - ((start - low) / step).floor() * step;
    }
    let mut last = start;
    if matches!(dir, Dir::Down | Dir::Right | Dir::Both) {
        last = start + ((high - start) / step).floor() * step;
    }
    let count = ((last - first) / step).round() as i64 + 1;
    (0..count.max(0)).map(|i| first + i as f64 * step).collect()
}

fn draw_layer(c: &mut Canvas, layer: &Layer, width: f64, height: f64) {
    match *layer {
        Layer::HLines(step, y0, dir, x0) => {
            for y in steps(y0, step, dir, 0.0, height) {
                c.line(x0, y, width, y);
            }
        }
        Layer::VLines(step, x0, dir, top, bottom) => {
            let bottom = bottom.unwrap_or(height);
            for x in steps(x0, step, dir, 0.0, width) {
                c.line(x, top, x, bottom);
            }
        }
        Layer::VLine(x) => c.line(x, 0.0, x, height),
        Layer::Line(x1, y1, x2, y2) => c.line(x1, y1, x2, y2),
        Layer::Dots(step, x0, y0, dir) => {
            let xs = steps(x0, step, Dir::Both, 0.0, width);
            for y in steps(y0, step, dir, 0.0, height) {
                for x in &xs {
                    c.rect(*x, y, 2.5, 2.5, false, true);
                }
            }
        }
        Layer::Checklist => {
            // A line for the deadline at the top, then a box and line per row
            c.line(0.0, CHECKLIST_DEADLINE_Y, width, CHECKLIST_DEADLINE_Y);
            c.save();
            c.translate(PAGE_W / 2.0 + 522.0, 152.0 + 24.0 * 0.8);
            c.scale(1.0, -1.0);
            c.helvetica(24.0, "Deadline");
            c.restore();
            let mut y = CHECKLIST_TOP;
            while y < height {
                c.rect(CHECKLIST_BOX_X, y, CHECKLIST_BOX, CHECKLIST_BOX, true, false);
                c.line(CHECKLIST_LINE_X, y + CHECKLIST_BOX, width, y + CHECKLIST_BOX);
                y += CHECKLIST_ROW;
            }
        }
    }
}

/// Draw an SVG or PNG template, scaled to the page width, from the top, then
/// fade it by covering it with translucent white.
fn draw_file(c: &mut Canvas, path: &std::path::Path, width_px: f64, height_px: f64, alpha: f64) -> Result<(), String> {
    let image = if path.extension().is_some_and(|e| e == "svg") { load_svg(path)? } else { load_png(path)? };
    let draw_h = image.height as f64 * width_px / image.width as f64;
    c.save();
    c.translate(-width_px / 2.0, draw_h);
    c.scale(1.0, -1.0);
    c.transform(width_px, 0.0, 0.0, draw_h, 0.0, 0.0);
    c.image(image);
    c.restore();
    if alpha < 1.0 {
        c.save();
        c.fill_rgb(1.0, 1.0, 1.0);
        c.fill_alpha(1.0 - alpha);
        c.rect(-width_px / 2.0, 0.0, width_px, height_px, false, true);
        c.restore();
    }
    Ok(())
}

fn split_alpha(rgba: &[u8], premultiplied: bool) -> (Vec<u8>, Option<Vec<u8>>) {
    let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
    let mut a = Vec::with_capacity(rgba.len() / 4);
    for px in rgba.chunks_exact(4) {
        let alpha = px[3];
        for &v in &px[..3] {
            let v = if premultiplied && alpha > 0 && alpha < 255 {
                ((v as u32 * 255 + alpha as u32 / 2) / alpha as u32).min(255) as u8
            } else {
                v
            };
            rgb.push(v);
        }
        a.push(alpha);
    }
    let opaque = a.iter().all(|v| *v == 255);
    (rgb, if opaque { None } else { Some(a) })
}

fn load_svg(path: &std::path::Path) -> Result<Image, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let tree = resvg::usvg::Tree::from_data(&data, &resvg::usvg::Options::default()).map_err(|e| e.to_string())?;
    let size = tree.size();
    // Rasterised at twice the screen's resolution
    let scale = (2.0 * PAGE_W as f32 / size.width()).max(0.01);
    let w = (size.width() * scale).ceil() as u32;
    let h = (size.height() * scale).ceil() as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w.max(1), h.max(1)).ok_or("image too large")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let (rgb, alpha) = split_alpha(pixmap.data(), true);
    Ok(Image { width: w.max(1), height: h.max(1), rgb, alpha })
}

fn load_png(path: &std::path::Path) -> Result<Image, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut decoder = png::Decoder::new(std::io::BufReader::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let data = &buf[..info.buffer_size()];
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::GrayscaleAlpha => data.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Rgb => data.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|v| [*v, *v, *v, 255]).collect(),
        _ => return Err("unsupported PNG".into()),
    };
    let (rgb, alpha) = split_alpha(&rgba, false);
    Ok(Image { width: info.width, height: info.height, rgb, alpha })
}

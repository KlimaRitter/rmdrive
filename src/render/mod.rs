//! Render reMarkable documents, with their annotations, as PDF.
//!
//! Handles the page format written by reMarkable software 3.0 and later
//! (version 6 of the `.lines` format), as well as the older versions 3 and
//! 5, so documents that mix both can be rendered.

pub mod canvas;
pub mod fonts;
pub mod lines;
pub mod pdf;
pub mod pens;
mod rm_metrics;
pub mod template_format;
pub mod templates;

use std::collections::HashMap;

use serde_json::Value;

use canvas::{Canvas, Resources};
use fonts::FontKind;
use pens::{stroke_segments, HIGHLIGHT_ALPHA, HIGHLIGHTER};

pub const SCREEN_WIDTH: f64 = 1404.0;
pub const SCREEN_HEIGHT: f64 = 1872.0;
pub const SCREEN_DPI: f64 = 226.0;
/// PDF points per screen pixel
pub const NOTEBOOK_SCALE: f64 = 72.0 / SCREEN_DPI;

/// Bump whenever the drawing changes, so saved renders are redrawn.
pub const RENDERER_VERSION: &str = "rust-1";

#[derive(Debug, Clone)]
pub struct RenderError(pub String);

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RenderError {}

/// A point, in the units rmscene uses: x and y in screen pixels (x from the
/// centre of the page), speed * 4, direction in 0-255, width * 4 and
/// pressure in 0-255.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
    pub speed: f64,
    pub direction: f64,
    pub width: f64,
    pub pressure: f64,
}

#[derive(Clone, Debug)]
pub struct Stroke {
    pub tool: u32,
    pub color: u32,
    pub thickness: f64,
    pub points: Vec<Point>,
    pub rgba: Option<[u8; 4]>,
}

/// Highlighted text in a PDF or EPUB.
#[derive(Clone, Debug)]
pub struct Highlight {
    pub color: u32,
    pub rects: Vec<(f64, f64, f64, f64)>,
    pub rgba: Option<[u8; 4]>,
}

pub type Font = FontKind;

#[derive(Clone, Debug)]
pub struct TextLine {
    pub x: f64,
    pub y: f64,
    pub text: String,
    pub size: f64,
    pub font: Font,
}

#[derive(Clone, Debug, Default)]
pub struct PageContent {
    pub strokes: Vec<Stroke>,
    pub highlights: Vec<Highlight>,
    pub text: Vec<TextLine>,
}

impl PageContent {
    pub fn is_empty(&self) -> bool {
        self.strokes.is_empty() && self.highlights.is_empty() && self.text.is_empty()
    }

    /// (xmin, xmax, ymin, ymax) of everything on the page.
    pub fn bounds(&self) -> Option<(f64, f64, f64, f64)> {
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for s in &self.strokes {
            xs.extend(s.points.iter().map(|p| p.x));
            ys.extend(s.points.iter().map(|p| p.y));
        }
        for h in &self.highlights {
            for (x, y, w, hh) in &h.rects {
                xs.extend([*x, x + w]);
                ys.extend([*y, y + hh]);
            }
        }
        for t in &self.text {
            xs.push(t.x);
            ys.push(t.y);
        }
        if xs.is_empty() {
            return None;
        }
        let min = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
        let max = |v: &[f64]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        Some((min(&xs), max(&xs), min(&ys), max(&ys)))
    }
}

pub use lines::{is_v6, read_page};

// Drawing -------------------------------------------------------------------------

/// How opaque a highlighter or shader stroke is.
fn marker_alpha(stroke: &Stroke, on_pdf: bool) -> f64 {
    if HIGHLIGHTER.contains(&stroke.tool) {
        return if on_pdf { 0.9 } else { 1.0 };
    }
    if on_pdf {
        0.35
    } else {
        0.5
    }
}

/// Draw strokes.  With `marker_on_pdf` set, they are highlighters or
/// shaders, drawn with marker opacity.
fn draw_strokes(c: &mut Canvas, strokes: &[&Stroke], marker_on_pdf: Option<bool>) {
    for stroke in strokes {
        c.line_cap(if HIGHLIGHTER.contains(&stroke.tool) { 2 } else { 1 });
        for seg in stroke_segments(stroke) {
            let alpha = match marker_on_pdf {
                Some(on_pdf) => marker_alpha(stroke, on_pdf),
                None => seg.alpha,
            };
            let (r, g, b) = seg.rgb;
            c.stroke_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
            c.stroke_alpha(alpha);
            c.line_width(seg.width);
            let p0 = seg.points[0];
            c.move_to(p0.x, p0.y);
            if seg.points.len() == 1 {
                c.line_to(p0.x + 0.01, p0.y);
            }
            for p in &seg.points[1..] {
                c.line_to(p.x, p.y);
            }
            c.paint(true, false);
        }
    }
}

pub struct PageSpec<'a> {
    pub width: f64,
    pub height: f64,
    pub scale: f64,
    pub template: Option<&'a str>,
    pub template_alpha: f64,
    pub on_pdf: bool,
    /// Replaces the usual placement (top centre, x right and y down)
    pub transform: Option<[f64; 6]>,
}

/// Draw `content` on a page, over its template.
fn draw_page(c: &mut Canvas, content: &PageContent, spec: &PageSpec, cloud: &HashMap<String, Value>) {
    c.save();
    match spec.transform {
        Some(t) => c.transform(t[0], t[1], t[2], t[3], t[4], t[5]),
        None => {
            c.translate(spec.width / 2.0, spec.height);
            c.scale(spec.scale, -spec.scale);
        }
    }
    if let Some(t) = spec.template {
        templates::draw(c, t, spec.width / spec.scale, spec.height / spec.scale, spec.template_alpha, cloud);
    }
    c.line_cap(1);
    c.line_join(1);

    // Highlighters and shaders sit under the ink, as on the tablet, so they
    // are drawn first.  On PDF pages they are multiplied with the page, so
    // the printed text under them stays readable.
    let markers: Vec<&Stroke> = content.strokes.iter().filter(|s| pens::is_marker(s.tool)).collect();
    let others: Vec<&Stroke> = content.strokes.iter().filter(|s| !pens::is_marker(s.tool)).collect();
    if spec.on_pdf {
        c.multiply(true);
    }
    for h in &content.highlights {
        let (r, g, b) = match h.rgba {
            Some(c) => (c[0], c[1], c[2]),
            None => pens::highlighter_palette(h.color)
                .or_else(|| pens::palette(h.color))
                .unwrap_or_else(|| pens::palette(9).unwrap()),
        };
        c.fill_rgb(r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
        // Solid on notebook pages, as the tablet shows them
        c.fill_alpha(if spec.on_pdf { HIGHLIGHT_ALPHA } else { 1.0 });
        for (x, y, w, hh) in &h.rects {
            c.rect(*x, *y, *w, *hh, false, true);
        }
    }
    c.fill_alpha(1.0);
    draw_strokes(c, &markers, Some(spec.on_pdf));
    c.multiply(false);
    draw_strokes(c, &others, None);
    c.stroke_alpha(1.0);

    c.fill_rgb(0.0, 0.0, 0.0);
    for line in &content.text {
        c.save();
        c.translate(line.x, line.y);
        c.scale(1.0, -1.0);
        c.text(line.font, line.size, &line.text);
        c.restore();
    }
    c.restore();
}

// Documents -----------------------------------------------------------------------

/// Where handwriting in the old page format (before software 3.0) lies on a
/// PDF page with visible area `box_`.
///
/// The tablet showed the page as large as fitted the screen, from the top
/// left corner; wide pages were turned a quarter to the left.  The page is
/// extended to the screen's shape so no handwriting is cut off.  Returns
/// (points per screen pixel, the extended box, the drawing transform).
pub fn old_pdf_placement(box_: [f64; 4], rotate: i64) -> (f64, [f64; 4], [f64; 6]) {
    let [mut x0, mut y0, x1, y1] = box_;
    let (w, h) = (x1 - x0, y1 - y0);
    let turned = (w > h) != (rotate.rem_euclid(180) == 90);
    let screen_ratio = SCREEN_WIDTH / SCREEN_HEIGHT;
    let mut x1 = x1;
    if !turned {
        let s;
        if w / h <= screen_ratio {
            s = h / SCREEN_HEIGHT;
            x1 = x0 + SCREEN_WIDTH * s; // Extra space to the right
        } else {
            s = w / SCREEN_WIDTH;
            y0 = y1 - SCREEN_HEIGHT * s; // Extra space at the bottom
        }
        let width = x1 - x0;
        (s, [x0, y0, x1, y1], [s, 0.0, 0.0, -s, width / 2.0, y1 - y0])
    } else {
        // The screen's top is the page's right edge, its left the page's top
        let s;
        if h / w <= screen_ratio {
            s = w / SCREEN_HEIGHT;
            y0 = y1 - SCREEN_WIDTH * s;
        } else {
            s = h / SCREEN_WIDTH;
            x0 = x1 - SCREEN_HEIGHT * s;
        }
        let height = y1 - y0;
        (s, [x0, y0, x1, y1], [0.0, -s, -s, 0.0, SCREEN_HEIGHT * s, height - SCREEN_WIDTH / 2.0 * s])
    }
}

/// (page id, base PDF page index or None) for each page shown.
pub fn page_order(content: &Value, has_base: bool) -> Vec<(Option<String>, Option<usize>)> {
    let mut pages = Vec::new();
    if let Some(list) = content.get("cPages").and_then(|c| c.get("pages")).and_then(Value::as_array) {
        if !list.is_empty() {
            for page in list {
                let deleted = page.get("deleted").and_then(|d| d.get("value")).is_some_and(|v| match v {
                    Value::Bool(b) => *b,
                    Value::Number(n) => n.as_f64() != Some(0.0),
                    Value::Null => false,
                    _ => true,
                });
                if deleted {
                    continue;
                }
                let redir = page.get("redir").and_then(|r| r.get("value")).and_then(Value::as_i64);
                let index = match redir {
                    Some(r) if has_base && r >= 0 => Some(r as usize),
                    _ => None,
                };
                let id = page.get("id").and_then(Value::as_str).map(str::to_string);
                pages.push((id, index));
            }
            return pages;
        }
    }
    let redirect: Vec<i64> = content
        .get("redirectionPageMap")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|v| v.as_i64().unwrap_or(-1)).collect())
        .unwrap_or_default();
    for (i, id) in content.get("pages").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let index = redirect.get(i).copied().unwrap_or(i as i64);
        let index = if has_base && index >= 0 { Some(index as usize) } else { None };
        pages.push((id.as_str().map(str::to_string), index));
    }
    pages
}

/// One page of the output, before it is put together.
pub enum Planned {
    /// A page of the base PDF, maybe with drawing on top
    Base { index: usize, overlay: Option<pdf::Overlay>, new_box: Option<[f64; 4]> },
    /// A page of our own
    New(pdf::Overlay),
}

/// Render a document, given its files, as a PDF.  `template_alpha` is how
/// strongly page templates show (0 hides them).
pub fn render(
    doc_id: &str,
    files: &HashMap<String, Vec<u8>>,
    progress: Option<Box<dyn Fn(f64) + Send>>,
    template_alpha: f64,
    cloud_templates: &HashMap<String, Value>,
) -> Result<Vec<u8>, RenderError> {
    let content: Value = files
        .get(&format!("{doc_id}.content"))
        .and_then(|d| serde_json::from_slice(d).ok())
        .unwrap_or(Value::Object(Default::default()));
    let base_data = files.get(&format!("{doc_id}.pdf")).filter(|d| !d.is_empty());
    let base = match base_data {
        Some(d) => Some(pdf::BasePdf::load(d).map_err(|e| RenderError(format!("Could not read the PDF: {e}")))?),
        None => None,
    };
    let mut pages = page_order(&content, base.is_some());
    let page_templates = templates::page_templates(doc_id, files);
    if pages.is_empty() {
        if let Some(b) = &base {
            pages = (0..b.page_count()).map(|i| (None, Some(i))).collect();
        }
    }
    if pages.is_empty() {
        pages = vec![(None, None)]; // An empty notebook: one blank page
    }

    let mut res = Resources::default();
    let mut plan = Vec::new();
    let mut any_overlay = false;
    let total = pages.len();
    for (i, (page_id, index)) in pages.iter().enumerate() {
        let rm = page_id.as_ref().and_then(|id| files.get(&format!("{doc_id}/{id}.rm")));
        let mut page_content = None;
        if let Some(rm) = rm {
            match read_page(rm) {
                Ok(c) => page_content = Some(c),
                Err(e) => log::warn!("Skipping annotations on page {}: {e}", i + 1),
            }
        }
        let base_page = match (index, &base) {
            (Some(ix), Some(b)) if *ix < b.page_count() => Some(*ix),
            _ => None,
        };
        let (width, height, scale, transform, new_box);
        if let (Some(ix), Some(b)) = (base_page, &base) {
            let Some(pc) = page_content.as_ref().filter(|c| !c.is_empty()) else {
                plan.push(Planned::Base { index: ix, overlay: None, new_box: None });
                continue;
            };
            let _ = pc;
            let rm = rm.unwrap();
            if !is_v6(rm) {
                // Written before software 3.0: the page filled the screen
                let (s, nb, t) = old_pdf_placement(b.visible_box(ix), b.rotation(ix));
                width = nb[2] - nb[0];
                height = nb[3] - nb[1];
                scale = s;
                transform = Some(t);
                new_box = Some(nb);
            } else {
                let mb = b.media_box(ix);
                width = mb[2] - mb[0];
                height = mb[3] - mb[1];
                // Annotations are stored at the screen's resolution, whatever
                // the size of the page, measured from its top centre.
                scale = NOTEBOOK_SCALE;
                transform = None;
                new_box = None;
            }
        } else {
            scale = NOTEBOOK_SCALE;
            let (mut wpx, mut hpx) = (SCREEN_WIDTH, SCREEN_HEIGHT);
            if let Some((xmin, xmax, _, ymax)) = page_content.as_ref().and_then(|c| c.bounds()) {
                wpx = wpx.max(2.0 * xmin.abs().max(xmax.abs()) + 20.0);
                hpx = hpx.max(ymax + 40.0);
            }
            width = wpx * scale;
            height = hpx * scale;
            transform = None;
            new_box = None;
        }
        let template = if base_page.is_none() {
            page_id.as_ref().and_then(|id| page_templates.get(id)).map(String::as_str)
        } else {
            None
        };
        let mut c = Canvas::new(&mut res);
        if page_content.is_some() || template.is_some() {
            let spec = PageSpec { width, height, scale, template, template_alpha, on_pdf: base_page.is_some(), transform };
            let empty = PageContent::default();
            draw_page(&mut c, page_content.as_ref().unwrap_or(&empty), &spec, cloud_templates);
        }
        let overlay = pdf::Overlay { width, height, content: c.out.into_bytes(), used: c.used };
        any_overlay = true;
        plan.push(match base_page {
            Some(ix) => Planned::Base { index: ix, overlay: Some(overlay), new_box },
            None => Planned::New(overlay),
        });
        if let Some(p) = &progress {
            p((i + 1) as f64 / total as f64 * 90.0);
        }
    }

    if !any_overlay {
        if let Some(d) = base_data {
            return Ok(d.clone());
        }
    }
    let out = pdf::assemble(base, plan, res).map_err(|e| RenderError(format!("Could not write the PDF: {e}")))?;
    if let Some(p) = &progress {
        p(100.0);
    }
    Ok(out)
}

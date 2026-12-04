//! A small PDF drawing surface: writes content streams and keeps track of
//! the resources (transparency states, fonts, images) they use.

use std::collections::BTreeMap;
use std::fmt::Write;

use super::fonts::{FontSet, FontKind};

/// Transparency and blending, as an ExtGState.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GState {
    pub stroke_alpha: f64,
    pub fill_alpha: f64,
    pub multiply: bool,
}

impl Default for GState {
    fn default() -> Self {
        GState { stroke_alpha: 1.0, fill_alpha: 1.0, multiply: false }
    }
}

impl GState {
    pub fn key(&self) -> String {
        format!("{:.4}/{:.4}/{}", self.stroke_alpha, self.fill_alpha, self.multiply)
    }
}

/// An image to place on a page (RGB, with an optional alpha channel).
#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
}

/// Resources shared by all pages of a document.
#[derive(Default)]
pub struct Resources {
    pub gstates: Vec<GState>,
    pub fonts: FontSet,
    pub images: Vec<Image>,
    /// Whether the standard Helvetica font is used
    pub helvetica: bool,
}

impl Resources {
    fn gstate_name(&mut self, g: GState) -> (String, usize) {
        let i = match self.gstates.iter().position(|x| x.key() == g.key()) {
            Some(i) => i,
            None => {
                self.gstates.push(g);
                self.gstates.len() - 1
            }
        };
        (format!("RmGs{i}"), i)
    }
}

/// Which shared resources one page uses.
#[derive(Default, Clone)]
pub struct Used {
    pub gstates: BTreeMap<String, usize>,
    pub fonts: BTreeMap<String, FontKind>,
    pub images: BTreeMap<String, usize>,
    pub helvetica: bool,
}

pub struct Canvas<'r> {
    pub out: String,
    pub res: &'r mut Resources,
    pub used: Used,
    gs: GState,
    stack: Vec<GState>,
}

fn n(v: f64) -> String {
    if v.is_finite() {
        let s = format!("{:.4}", v);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        if s == "-0" || s.is_empty() {
            "0".into()
        } else {
            s.to_string()
        }
    } else {
        "0".into()
    }
}

impl<'r> Canvas<'r> {
    pub fn new(res: &'r mut Resources) -> Canvas<'r> {
        Canvas { out: String::new(), res, used: Used::default(), gs: GState::default(), stack: Vec::new() }
    }

    fn op(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    pub fn save(&mut self) {
        self.stack.push(self.gs);
        self.op("q");
    }

    pub fn restore(&mut self) {
        if let Some(g) = self.stack.pop() {
            self.gs = g;
            self.op("Q");
        }
    }

    pub fn transform(&mut self, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) {
        let s = format!("{} {} {} {} {} {} cm", n(a), n(b), n(c), n(d), n(e), n(f));
        self.op(&s);
    }

    pub fn translate(&mut self, x: f64, y: f64) {
        self.transform(1.0, 0.0, 0.0, 1.0, x, y);
    }

    pub fn scale(&mut self, x: f64, y: f64) {
        self.transform(x, 0.0, 0.0, y, 0.0, 0.0);
    }

    pub fn line_cap(&mut self, cap: u8) {
        self.op(&format!("{cap} J"));
    }

    pub fn line_join(&mut self, join: u8) {
        self.op(&format!("{join} j"));
    }

    pub fn line_width(&mut self, w: f64) {
        self.op(&format!("{} w", n(w)));
    }

    pub fn stroke_rgb(&mut self, r: f64, g: f64, b: f64) {
        self.op(&format!("{} {} {} RG", n(r), n(g), n(b)));
    }

    pub fn fill_rgb(&mut self, r: f64, g: f64, b: f64) {
        self.op(&format!("{} {} {} rg", n(r), n(g), n(b)));
    }

    fn set_gs(&mut self, g: GState) {
        if g == self.gs {
            return;
        }
        self.gs = g;
        let (name, index) = self.res.gstate_name(g);
        self.used.gstates.insert(name.clone(), index);
        self.op(&format!("/{name} gs"));
    }

    pub fn stroke_alpha(&mut self, a: f64) {
        let g = GState { stroke_alpha: a.clamp(0.0, 1.0), ..self.gs };
        self.set_gs(g);
    }

    pub fn fill_alpha(&mut self, a: f64) {
        let g = GState { fill_alpha: a.clamp(0.0, 1.0), ..self.gs };
        self.set_gs(g);
    }

    pub fn multiply(&mut self, on: bool) {
        let g = GState { multiply: on, ..self.gs };
        self.set_gs(g);
    }

    pub fn move_to(&mut self, x: f64, y: f64) {
        let _ = writeln!(self.out, "{} {} m", n(x), n(y));
    }

    pub fn line_to(&mut self, x: f64, y: f64) {
        let _ = writeln!(self.out, "{} {} l", n(x), n(y));
    }

    #[allow(dead_code)]
    pub fn curve_to(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, x: f64, y: f64) {
        let _ = writeln!(self.out, "{} {} {} {} {} {} c", n(x1), n(y1), n(x2), n(y2), n(x), n(y));
    }

    #[allow(dead_code)]
    pub fn close(&mut self) {
        self.op("h");
    }

    /// Paint the current path.
    pub fn paint(&mut self, stroke: bool, fill: bool) {
        self.op(match (stroke, fill) {
            (true, true) => "B",
            (true, false) => "S",
            (false, true) => "f",
            (false, false) => "n",
        });
    }

    pub fn rect(&mut self, x: f64, y: f64, w: f64, h: f64, stroke: bool, fill: bool) {
        let _ = writeln!(self.out, "{} {} {} {} re", n(x), n(y), n(w), n(h));
        self.paint(stroke, fill);
    }

    pub fn line(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) {
        self.move_to(x1, y1);
        self.line_to(x2, y2);
        self.op("S");
    }

    /// Clip to a rectangle.
    pub fn clip_rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        let _ = writeln!(self.out, "{} {} {} {} re W n", n(x), n(y), n(w), n(h));
    }

    /// Text in one of our embedded fonts, with its baseline starting at the
    /// origin.
    pub fn text(&mut self, font: FontKind, size: f64, text: &str) {
        let hex = self.res.fonts.encode(font, text);
        let name = font.resource_name().to_string();
        self.used.fonts.insert(name.clone(), font);
        self.op(&format!("BT /{name} {} Tf 0 0 Td <{hex}> Tj ET", n(size)));
    }

    /// Text in the standard Helvetica font (Latin-1 only).
    pub fn helvetica(&mut self, size: f64, text: &str) {
        self.used.helvetica = true;
        self.res.helvetica = true;
        let mut s = String::new();
        for c in text.chars() {
            let code = c as u32;
            let b = if code < 256 { code as u8 } else { b'?' };
            match b {
                b'(' | b')' | b'\\' => {
                    s.push('\\');
                    s.push(b as char);
                }
                32..=126 => s.push(b as char),
                _ => s.push_str(&format!("\\{:03o}", b)),
            }
        }
        self.op(&format!("BT /RmHelv {} Tf 0 0 Td ({s}) Tj ET", n(size)));
    }

    /// Draw an image into the unit square (scale it with `transform` first).
    pub fn image(&mut self, img: Image) {
        self.res.images.push(img);
        let i = self.res.images.len() - 1;
        let name = format!("RmIm{i}");
        self.used.images.insert(name.clone(), i);
        self.op(&format!("/{name} Do"));
    }
}

/// Width of `text` in Helvetica at `size`, as reportlab measures it.
pub fn helvetica_width(text: &str, size: f64) -> f64 {
    const W: [u16; 224] = [
        278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556,
        556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667,
        556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556,
        556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722,
        500, 500, 500, 334, 260, 334, 584, 350, 556, 350, 222, 556, 333, 1000, 556, 556, 333, 1000, 667, 333, 1000,
        350, 611, 350, 350, 222, 222, 333, 333, 350, 556, 1000, 333, 1000, 500, 333, 944, 350, 500, 667, 278, 333,
        556, 556, 556, 556, 260, 556, 333, 737, 370, 556, 584, 333, 737, 333, 400, 584, 333, 333, 333, 556, 537, 278,
        333, 333, 365, 556, 834, 834, 834, 611, 667, 667, 667, 667, 667, 667, 1000, 722, 667, 667, 667, 667, 278, 278,
        278, 278, 722, 722, 778, 778, 778, 778, 778, 584, 778, 722, 722, 722, 722, 667, 667, 611, 556, 556, 556, 556,
        556, 556, 889, 500, 556, 556, 556, 556, 278, 278, 278, 278, 556, 556, 556, 556, 556, 556, 556, 584, 611, 556,
        556, 556, 556, 500, 556, 500,
    ];
    let total: u32 = text
        .chars()
        .map(|c| {
            let code = c as u32;
            if (32..256).contains(&code) {
                W[(code - 32) as usize] as u32
            } else {
                556
            }
        })
        .sum();
    total as f64 * size / 1000.0
}

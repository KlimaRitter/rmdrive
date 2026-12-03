//! Pen models: how wide, dark and see-through each tool draws.  Adapted
//! from rmc (https://github.com/ricklupton/rmc, MIT), which took them from
//! maxio; some factors were measured against the tablet.

use super::{Point, Stroke};

pub const PAINTBRUSH: [u32; 2] = [0, 12];
pub const PENCIL: [u32; 2] = [1, 14];
pub const BALLPOINT: [u32; 2] = [2, 15];
pub const MARKER: [u32; 2] = [3, 16];
pub const FINELINER: [u32; 2] = [4, 17];
pub const HIGHLIGHTER: [u32; 2] = [5, 18];
pub const ERASER: [u32; 1] = [6];
pub const MECHANICAL_PENCIL: [u32; 2] = [7, 13];
pub const ERASE_AREA: [u32; 1] = [8];
pub const CALLIGRAPHY: [u32; 1] = [21];
pub const SHADER: [u32; 1] = [23];

/// Highlighters are multiplied with the page, so they can be fairly strong
pub const HIGHLIGHT_ALPHA: f64 = 0.75;

pub type Rgb = (u8, u8, u8);

pub fn palette(color: u32) -> Option<Rgb> {
    Some(match color {
        0 => (0, 0, 0),
        1 => (144, 144, 144),
        2 => (255, 255, 255),
        3 => (251, 247, 25),
        4 => (0, 255, 0),
        5 => (255, 192, 203),
        6 => (78, 105, 201),
        7 => (179, 62, 57),
        8 => (125, 125, 125),
        9 => (255, 232, 110),
        10 => (161, 216, 125),
        11 => (139, 208, 229),
        12 => (183, 130, 205),
        13 => (247, 232, 81),
        _ => return None,
    })
}

/// Highlighter colours as the tablet shows them, where they differ from pens
pub fn highlighter_palette(color: u32) -> Option<Rgb> {
    (color == 3).then_some((255, 237, 117))
}

pub fn is_marker(tool: u32) -> bool {
    HIGHLIGHTER.contains(&tool) || SHADER.contains(&tool)
}

fn clamp(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn tilt(direction: f64) -> f64 {
    direction * 2.0 * std::f64::consts::PI / 255.0
}

pub struct Segment<'a> {
    pub points: &'a [Point],
    pub width: f64,
    pub rgb: Rgb,
    pub alpha: f64,
}

/// The pieces of a stroke, each with its own width, colour and opacity.
pub fn stroke_segments(stroke: &Stroke) -> Vec<Segment<'_>> {
    let tool = stroke.tool;
    let base = stroke.thickness;
    let mut rgb = palette(stroke.color).unwrap_or((0, 0, 0));
    if HIGHLIGHTER.contains(&tool) {
        rgb = highlighter_palette(stroke.color).unwrap_or(rgb);
    }
    if let Some(c) = stroke.rgba {
        if stroke.color == 9 || is_marker(tool) {
            rgb = (c[0], c[1], c[2]);
        }
    }
    if ERASER.contains(&tool) || ERASE_AREA.contains(&tool) {
        return Vec::new();
    }

    let mut alpha = 1.0;
    let mut seg_len = 1000usize;
    type WidthFn = Box<dyn Fn(&Point, f64) -> f64>;
    let mut color_fn: Option<Box<dyn Fn(&Point) -> Rgb>> = None;
    let mut alpha_fn: Option<Box<dyn Fn(&Point) -> f64>> = None;
    let width_fn: WidthFn = if FINELINER.contains(&tool) {
        Box::new(move |_, _| base * 1.8)
    } else if BALLPOINT.contains(&tool) {
        seg_len = 5;
        if stroke.color == 0 {
            color_fn = Some(Box::new(|p: &Point| {
                let intensity = clamp(-0.1 * (p.speed / 4.0) / 35.0 + 1.2 * p.pressure / 255.0 + 0.5);
                let v = (((intensity - 1.0).abs() * 255.0) as i64).min(60) as u8;
                (v, v, v)
            }));
        }
        Box::new(|p, _| (0.5 + p.pressure / 255.0) + p.width / 4.0 - 0.5 * (p.speed / 4.0) / 50.0)
    } else if MARKER.contains(&tool) {
        seg_len = 3;
        Box::new(|p, last| 0.9 * (p.width / 4.0 - 0.4 * tilt(p.direction)) + 0.1 * last)
    } else if PENCIL.contains(&tool) {
        seg_len = 2;
        alpha_fn = Some(Box::new(|p: &Point| clamp(-0.1 * (p.speed / 4.0) / 35.0 + p.pressure / 255.0) - 0.1));
        Box::new(move |p, _| {
            let w = 0.7
                * (((0.8 * base) + (0.5 * p.pressure / 255.0)) * (p.width / 4.0)
                    - 0.25 * tilt(p.direction).powf(1.8)
                    - 0.6 * (p.speed / 4.0) / 50.0);
            w.min(base * 10.0)
        })
    } else if MECHANICAL_PENCIL.contains(&tool) {
        alpha = 0.7;
        Box::new(move |_, _| base * base)
    } else if PAINTBRUSH.contains(&tool) {
        seg_len = 2;
        // Measured against the tablet: about 0.6 of rmc's brush width
        Box::new(|p, _| {
            0.42 * ((1.0 + 1.4 * p.pressure / 255.0) * (p.width / 4.0) - 0.5 * tilt(p.direction) - (p.speed / 4.0) / 50.0)
        })
    } else if HIGHLIGHTER.contains(&tool) {
        alpha = HIGHLIGHT_ALPHA;
        Box::new(|p, _| (p.width / 4.0).max(15.0))
    } else if SHADER.contains(&tool) {
        alpha = 0.35;
        Box::new(|p, _| (p.width / 4.0).max(12.0))
    } else {
        // Calligraphy and anything new
        seg_len = if CALLIGRAPHY.contains(&tool) { 2 } else { 1000 };
        Box::new(move |p, _| if p.width != 0.0 { p.width / 4.0 } else { base * 2.0 })
    };

    let points = &stroke.points;
    let mut out = Vec::new();
    let mut last_width = 0.0;
    let mut start = 0;
    while start < points.len() {
        let from = start.saturating_sub(1);
        let to = (start + seg_len).min(points.len());
        let p = &points[start];
        let width = width_fn(p, last_width).max(0.5);
        let color = color_fn.as_ref().map(|f| f(p)).unwrap_or(rgb);
        let a = alpha_fn.as_ref().map(|f| f(p)).unwrap_or(alpha);
        last_width = width;
        if a > 0.0 {
            out.push(Segment { points: &points[from..to], width, rgb: color, alpha: a });
        }
        start += seg_len;
    }
    out
}

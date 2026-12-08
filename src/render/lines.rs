//! Reading handwriting pages (`.rm` files).
//!
//! Version 6 of the format (reMarkable software 3.0 and later) is a stream of
//! tagged blocks describing a CRDT scene tree; this reader follows the
//! layout worked out by rmscene (Rick Lupton, MIT) and ddvk's reader.  The
//! older versions 3 and 5 are flat lists of layers, strokes and points.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::f64::consts::PI;

use super::{Highlight, PageContent, Point, RenderError, Stroke, TextLine, SCREEN_WIDTH};

pub const V6_HEADER: &[u8] = b"reMarkable .lines file, version=6";
const OLD_HEADER: &[u8] = b"reMarkable .lines file, version=";
const HEADER_LEN: usize = 43;

pub fn is_v6(data: &[u8]) -> bool {
    data.starts_with(V6_HEADER)
}

pub fn read_page(data: &[u8]) -> Result<PageContent, RenderError> {
    if is_v6(data) {
        return read_v6(data);
    }
    if data.starts_with(OLD_HEADER) {
        return read_old(data);
    }
    Err(RenderError("Unknown page format".into()))
}

// Versions 3 and 5 ------------------------------------------------------------------

fn read_old(data: &[u8]) -> Result<PageContent, RenderError> {
    let version = data.get(OLD_HEADER.len()).map(|b| b.wrapping_sub(b'0')).unwrap_or(0);
    if version != 3 && version != 5 {
        return Err(RenderError(format!("Unsupported .lines version {version}")));
    }
    let truncated = || RenderError("Page data is truncated".into());
    let mut pos = HEADER_LEN;
    let u32_at = |pos: &mut usize| -> Result<u32, RenderError> {
        let b = data.get(*pos..*pos + 4).ok_or_else(truncated)?;
        *pos += 4;
        Ok(u32::from_le_bytes(b.try_into().unwrap()))
    };
    let f32_at = |pos: &mut usize| -> Result<f32, RenderError> { Ok(f32::from_bits(u32_at(pos)?)) };
    let mut strokes = Vec::new();
    let n_layers = u32_at(&mut pos)?;
    for _ in 0..n_layers {
        let n_strokes = u32_at(&mut pos)?;
        for _ in 0..n_strokes {
            let pen = u32_at(&mut pos)?;
            let mut color = u32_at(&mut pos)?;
            let _ = u32_at(&mut pos)?;
            let thickness = f32_at(&mut pos)? as f64;
            if version == 5 {
                let _ = u32_at(&mut pos)?;
            }
            let n_seg = u32_at(&mut pos)?;
            let mut points = Vec::with_capacity(n_seg.min(100_000) as usize);
            for _ in 0..n_seg {
                let x = f32_at(&mut pos)? as f64;
                let y = f32_at(&mut pos)? as f64;
                let speed = f32_at(&mut pos)? as f64;
                let tilt = f32_at(&mut pos)? as f64;
                let width = f32_at(&mut pos)? as f64;
                let pressure = f32_at(&mut pos)? as f64;
                points.push(Point {
                    x: x - SCREEN_WIDTH / 2.0,
                    y,
                    speed: speed * 4.0,
                    direction: 255.0 * tilt / (2.0 * PI),
                    width: width * 4.0,
                    pressure: pressure * 255.0,
                });
            }
            if super::pens::HIGHLIGHTER.contains(&pen) && !matches!(color, 3..=5) {
                // Old highlighters were yellow; later ones could be yellow,
                // green or pink (3, 4, 5)
                color = 9;
            }
            strokes.push(Stroke { tool: pen, color, thickness, points, rgba: None });
        }
    }
    Ok(PageContent { strokes, highlights: Vec::new(), text: Vec::new() })
}

// Version 6 -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CrdtId(pub u8, pub u64);

const END_MARKER: CrdtId = CrdtId(0, 0);
const ROOT_NODE: CrdtId = CrdtId(0, 1);

#[derive(Debug)]
struct Malformed(String);

type R<T> = Result<T, Malformed>;

const TAG_ID: u8 = 0xF;
const TAG_LENGTH4: u8 = 0xC;
const TAG_BYTE8: u8 = 0x8;
const TAG_BYTE4: u8 = 0x4;
const TAG_BYTE1: u8 = 0x1;

/// Reads values from one block (a slice of the file).
struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn bytes(&mut self, n: usize) -> R<&'a [u8]> {
        let b = self.data.get(self.pos..self.pos + n).ok_or_else(|| Malformed("unexpected end of block".into()))?;
        self.pos += n;
        Ok(b)
    }
    fn u8(&mut self) -> R<u8> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> R<u16> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> R<u32> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }
    fn f32(&mut self) -> R<f64> {
        Ok(f32::from_bits(self.u32()?) as f64)
    }
    fn f64(&mut self) -> R<f64> {
        Ok(f64::from_bits(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap())))
    }
    fn varuint(&mut self) -> R<u64> {
        let mut shift = 0;
        let mut result: u64 = 0;
        loop {
            let b = self.u8()?;
            if shift < 64 {
                result |= ((b & 0x7F) as u64) << shift;
            }
            shift += 7;
            if b & 0x80 == 0 {
                return Ok(result);
            }
        }
    }
    fn crdt_id(&mut self) -> R<CrdtId> {
        Ok(CrdtId(self.u8()?, self.varuint()?))
    }
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn peek_tag(&mut self) -> Option<(u64, u8)> {
        let pos = self.pos;
        let tag = self.varuint().ok().map(|x| (x >> 4, (x & 0xF) as u8));
        self.pos = pos;
        tag
    }
    fn check_tag(&mut self, index: u64, kind: u8) -> bool {
        self.peek_tag() == Some((index, kind))
    }
    fn tag(&mut self, index: u64, kind: u8) -> R<()> {
        match self.peek_tag() {
            Some((i, k)) if i == index && k == kind => {
                self.varuint()?;
                Ok(())
            }
            other => Err(Malformed(format!("expected tag {index}/{kind:x}, got {other:?}"))),
        }
    }

    fn id(&mut self, i: u64) -> R<CrdtId> {
        self.tag(i, TAG_ID)?;
        self.crdt_id()
    }
    fn bool(&mut self, i: u64) -> R<bool> {
        self.tag(i, TAG_BYTE1)?;
        Ok(self.u8()? != 0)
    }
    fn byte(&mut self, i: u64) -> R<u8> {
        self.tag(i, TAG_BYTE1)?;
        self.u8()
    }
    fn int(&mut self, i: u64) -> R<u32> {
        self.tag(i, TAG_BYTE4)?;
        self.u32()
    }
    fn float(&mut self, i: u64) -> R<f64> {
        self.tag(i, TAG_BYTE4)?;
        self.f32()
    }
    fn double(&mut self, i: u64) -> R<f64> {
        self.tag(i, TAG_BYTE8)?;
        self.f64()
    }
    fn int_optional(&mut self, i: u64) -> R<Option<u32>> {
        if self.check_tag(i, TAG_BYTE4) {
            Ok(Some(self.int(i)?))
        } else {
            Ok(None)
        }
    }
    fn has_subblock(&mut self, i: u64) -> bool {
        self.remaining() > 0 && self.check_tag(i, TAG_LENGTH4)
    }

    /// Read a length-prefixed sub-block with `f`, then skip anything in it
    /// that `f` did not read.
    fn subblock<T>(&mut self, i: u64, f: impl FnOnce(&mut Reader<'a>) -> R<T>) -> R<T> {
        self.tag(i, TAG_LENGTH4)?;
        let len = self.u32()? as usize;
        let start = self.pos;
        let end = start.checked_add(len).filter(|e| *e <= self.data.len());
        let end = end.ok_or_else(|| Malformed("sub-block longer than its block".into()))?;
        let mut inner = Reader { data: &self.data[..end], pos: start };
        let value = f(&mut inner)?;
        self.pos = end;
        Ok(value)
    }

    fn string(&mut self, i: u64) -> R<String> {
        self.subblock(i, |r| {
            let len = r.varuint()? as usize;
            let _is_ascii = r.u8()?;
            let b = r.bytes(len)?;
            Ok(String::from_utf8_lossy(b).into_owned())
        })
    }

    fn lww<T>(&mut self, i: u64, f: impl FnOnce(&mut Reader<'a>) -> R<T>) -> R<T> {
        self.subblock(i, |r| {
            let _timestamp = r.id(1)?;
            f(r)
        })
    }

    fn color_optional(&mut self, i: u64) -> R<Option<[u8; 4]>> {
        if !self.check_tag(i, TAG_BYTE4) {
            return Ok(None);
        }
        let packed = self.int(i)?;
        // Stored as BGRA in a little-endian uint32
        Ok(Some([(packed >> 16) as u8, (packed >> 8) as u8, packed as u8, (packed >> 24) as u8]))
    }
}

#[derive(Clone, Debug)]
struct SeqItem<T> {
    id: CrdtId,
    left: CrdtId,
    right: CrdtId,
    value: T,
}

/// Order the items of a CRDT sequence by their left and right neighbours,
/// exactly as rmscene does.
fn toposort<T>(items: &[SeqItem<T>]) -> Vec<usize> {
    #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    enum K {
        Start,
        Id(CrdtId),
        End,
    }
    let index: HashMap<CrdtId, usize> = items.iter().enumerate().map(|(i, it)| (it.id, i)).collect();
    if index.is_empty() {
        return Vec::new();
    }
    let side = |id: CrdtId, left: bool| {
        if id == END_MARKER || !index.contains_key(&id) {
            if left {
                K::Start
            } else {
                K::End
            }
        } else {
            K::Id(id)
        }
    };
    // key comes after the values
    let mut data: HashMap<K, HashSet<K>> = HashMap::new();
    for it in index.keys().map(|id| &items[index[id]]) {
        let l = side(it.left, true);
        let r = side(it.right, false);
        data.entry(K::Id(it.id)).or_default().insert(l);
        data.entry(r).or_default().insert(K::Id(it.id));
    }
    let deps: Vec<K> = data.values().flat_map(|d| d.iter().copied()).collect();
    for d in deps {
        data.entry(d).or_default();
    }
    let mut out = Vec::new();
    loop {
        let ready: BTreeSet<K> = data.iter().filter(|(_, d)| d.is_empty()).map(|(k, _)| *k).collect();
        if ready.is_empty() || (ready.len() == 1 && ready.contains(&K::End)) {
            break;
        }
        for k in &ready {
            if let K::Id(id) = k {
                out.push(index[id]);
            }
        }
        data.retain(|k, _| !ready.contains(k));
        for d in data.values_mut() {
            d.retain(|k| !ready.contains(k));
        }
    }
    // Anything left over is in a cycle; keep it rather than lose it
    if out.len() < index.len() {
        let seen: HashSet<usize> = out.iter().copied().collect();
        let mut rest: Vec<usize> = (0..items.len()).filter(|i| !seen.contains(i) && index.get(&items[*i].id) == Some(i)).collect();
        rest.sort_by_key(|i| items[*i].id);
        out.extend(rest);
    }
    out
}

#[derive(Clone, Debug)]
enum SceneValue {
    Line(Stroke),
    Glyph(Highlight),
    Group(CrdtId),
    None,
}

#[derive(Default)]
struct Node {
    children: Vec<SeqItem<SceneValue>>,
    anchor_id: Option<CrdtId>,
    anchor_origin_x: Option<f64>,
}

#[derive(Clone, Debug)]
enum TextValue {
    Str(String),
    Format(u32),
}

struct RootText {
    items: Vec<(SeqItem<TextValue>, u32)>,
    styles: HashMap<CrdtId, u8>,
    pos_x: f64,
    pos_y: f64,
    /// How wide lines may be
    width: f64,
}

fn read_point(r: &mut Reader, version: u8) -> R<Point> {
    let x = r.f32()?;
    let y = r.f32()?;
    if version == 1 {
        let speed = r.f32()? * 4.0;
        let direction = 255.0 * r.f32()? / (PI * 2.0);
        let width = (r.f32()? * 4.0).round_ties_even();
        let pressure = r.f32()? * 255.0;
        Ok(Point { x, y, speed, direction, width, pressure })
    } else {
        let speed = r.u16()? as f64;
        let width = r.u16()? as f64;
        let direction = r.u8()? as f64;
        let pressure = r.u8()? as f64;
        Ok(Point { x, y, speed, direction, width, pressure })
    }
}

fn read_line(r: &mut Reader, version: u8) -> R<Stroke> {
    let tool = r.int(1)?;
    let color = r.int(2)?;
    let thickness = r.double(3)?;
    let _starting_length = r.float(4)?;
    let point_size = match version {
        1 => 0x18,
        2 => 0x0E,
        v => return Err(Malformed(format!("unknown line version {v}"))),
    };
    let points = r.subblock(5, |s| {
        let len = s.remaining();
        if len % point_size != 0 {
            return Err(Malformed("point data size mismatch".into()));
        }
        (0..len / point_size).map(|_| read_point(s, version)).collect::<R<Vec<_>>>()
    })?;
    let _timestamp = r.id(6)?;
    if r.remaining() >= 3 && r.check_tag(7, TAG_ID) {
        let _move_id = r.id(7)?;
    }
    let rgba = r.color_optional(8)?;
    Ok(Stroke { tool, color, thickness, points, rgba })
}

fn read_glyph(r: &mut Reader) -> R<Highlight> {
    let _start = r.int_optional(2)?;
    let _length = r.int_optional(3)?;
    let color = r.int(4)?;
    let _text = r.string(5)?;
    let rects = r.subblock(6, |s| {
        let n = s.varuint()?;
        (0..n).map(|_| Ok((s.f64()?, s.f64()?, s.f64()?, s.f64()?))).collect::<R<Vec<_>>>()
    })?;
    let rgba = r.color_optional(10)?;
    Ok(Highlight { color, rects, rgba })
}

fn read_root_text(r: &mut Reader) -> R<RootText> {
    let _block_id = r.id(1)?;
    let (items, styles) = r.subblock(2, |s| {
        let items = s.subblock(1, |s| {
            s.subblock(1, |s| {
                let n = s.varuint()?;
                (0..n)
                    .map(|_| {
                        s.subblock(0, |t| {
                            let id = t.id(2)?;
                            let left = t.id(3)?;
                            let right = t.id(4)?;
                            let deleted = t.int(5)?;
                            let value = if t.has_subblock(6) {
                                t.subblock(6, |v| {
                                    let len = v.varuint()? as usize;
                                    let _ = v.u8()?;
                                    let text = String::from_utf8_lossy(v.bytes(len)?).into_owned();
                                    if v.check_tag(2, TAG_BYTE4) {
                                        Ok(TextValue::Format(v.int(2)?))
                                    } else {
                                        Ok(TextValue::Str(text))
                                    }
                                })?
                            } else {
                                TextValue::Str(String::new())
                            };
                            Ok((SeqItem { id, left, right, value }, deleted))
                        })
                    })
                    .collect::<R<Vec<_>>>()
            })
        })?;
        let styles = s.subblock(2, |s| {
            s.subblock(1, |s| {
                let n = s.varuint()?;
                let mut styles = HashMap::new();
                for _ in 0..n {
                    let char_id = s.crdt_id()?;
                    let _timestamp = s.id(1)?;
                    let code = s.subblock(2, |f| {
                        let _c = f.u8()?;
                        f.u8()
                    })?;
                    styles.insert(char_id, if code <= 7 { code } else { 1 });
                }
                Ok(styles)
            })
        })?;
        Ok((items, styles))
    })?;
    let (pos_x, pos_y) = r.subblock(3, |s| Ok((s.f64()?, s.f64()?)))?;
    // Lines are as wide as the screen's text area unless the file says
    let width = if r.remaining() > 0 && r.check_tag(4, TAG_BYTE4) { r.float(4)? } else { -2.0 * pos_x };
    let width = if width.is_finite() && width > 100.0 { width } else { 936.0 };
    Ok(RootText { items, styles, pos_x, pos_y, width })
}

const TEXT_START_ANCHOR: CrdtId = CrdtId(0, 281474976710654);
const TEXT_END_ANCHOR: CrdtId = CrdtId(0, 281474976710655);

/// How a paragraph of typed text is set: font, size, line pitch, indent
/// and bullet, in screen pixels.  Measured against a PDF that a reMarkable
/// (software 3.x) exported of the same page.  The tablet's own fonts can't
/// be shipped; Noto Sans at 30.8 px is about as wide as its sans at 32, so
/// nearly all lines break at the same words (96% on a 10-page notebook).
struct ParaStyle {
    font: super::Font,
    size: f64,
    pitch: f64,
    indent: f64,
    /// The bullet or box, its font and its x offset from the text's left edge
    marker: Option<(&'static str, super::Font, f64)>,
}

const BODY_SIZE: f64 = 30.8;
const BODY_PITCH: f64 = 45.6;
/// Text starts this far right of the text's position
const TEXT_PAD: f64 = 4.0;
const BULLET_INDENT: f64 = 48.0;
const BULLET2_INDENT: f64 = 96.0;

fn para_style(style: u8) -> ParaStyle {
    use super::fonts::FontKind::{Sans, Serif};
    let body = |indent, marker| ParaStyle { font: Sans, size: BODY_SIZE, pitch: BODY_PITCH, indent, marker };
    match style {
        // The tablet's serif at 64 px; EB Garamond is narrower
        2 => ParaStyle { font: Serif, size: 72.0, pitch: 76.1, indent: 0.0, marker: None },
        3 => ParaStyle { font: Serif, size: 53.0, pitch: 54.7, indent: 0.0, marker: None },
        4 => body(BULLET_INDENT, Some(("•", Sans, 20.0))),
        5 => body(BULLET2_INDENT, Some(("◦", Serif, 68.0))),
        6 => body(BULLET_INDENT, Some(("□", Serif, 16.0))),
        7 => body(BULLET_INDENT, Some(("□", Serif, 16.0))),
        _ => body(0.0, None),
    }
}

/// From the baseline of one paragraph's last line to the next paragraph's
/// first baseline.
fn para_distance(prev: u8, next: u8) -> f64 {
    match (prev, next) {
        (_, 2) => 130.0,
        (_, 3) => 114.6,
        (2, _) => 70.4,
        (3, _) => 66.1,
        _ => 69.6,
    }
}

/// Where the first baseline sits below the text's position.
fn first_baseline(style: u8) -> f64 {
    match style {
        2 => 63.4,
        3 => 46.7,
        _ => FIRST_BODY_BASELINE,
    }
}
const FIRST_BODY_BASELINE: f64 = 33.8;

/// Handwriting anchored to text is placed relative to a point this far
/// above the baseline of the line its anchor is on: for plain text, 88
/// pixels above the text's position on the first line, as before.
const ANCHOR_ABOVE_BASELINE: f64 = FIRST_BODY_BASELINE + 88.0;

/// How much room `c` takes in a line on the tablet.  Sans text is measured
/// with the tablet's own widths, at the size that matches ours.
fn char_width(c: char, font: super::Font, size: f64) -> f64 {
    let ours = || super::fonts::text_width(font, size, c.encode_utf8(&mut [0; 4]));
    match font {
        super::Font::Sans => super::rm_metrics::sans_em(c).map_or_else(ours, |em| em * size * TABLET_SANS_SIZE / BODY_SIZE),
        _ => ours(),
    }
}
/// The tablet's body text size, which Noto Sans at BODY_SIZE stands in for
const TABLET_SANS_SIZE: f64 = 32.0;

/// Break a paragraph into lines no wider than `width`.  Each character
/// comes with its font; lines break after spaces, or anywhere in a word
/// longer than a line.  Returns the lines as lists of indices into `chars`.
fn wrap(chars: &[(char, super::Font)], size: f64, width: f64) -> Vec<std::ops::Range<usize>> {
    let w = |r: std::ops::Range<usize>| -> f64 { chars[r].iter().map(|(c, f)| char_width(*c, *f, size)).sum() };
    let mut lines = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        // Grow the line word by word
        let mut end = start;
        let mut fits_to = start;
        while end < chars.len() {
            let mut word_end = end;
            while word_end < chars.len() && chars[word_end].0 != ' ' {
                word_end += 1;
            }
            if w(start..word_end) > width && fits_to > start {
                break;
            }
            if w(start..word_end) > width {
                // One word longer than the line: break inside it
                let mut cut = start + 1;
                while cut < word_end && w(start..cut + 1) <= width {
                    cut += 1;
                }
                fits_to = cut;
                break;
            }
            while word_end < chars.len() && chars[word_end].0 == ' ' {
                word_end += 1;
            }
            end = word_end;
            fits_to = end;
        }
        lines.push(start..fits_to);
        start = fits_to;
    }
    lines
}

/// Lines of typed text, and the y positions of text anchors.
fn layout_text(text: Option<&RootText>) -> (Vec<TextLine>, HashMap<CrdtId, f64>) {
    let top = 234.0 - 88.0; // Where text starts on a page without any
    let mut anchors = HashMap::from([(TEXT_START_ANCHOR, top), (TEXT_END_ANCHOR, top)]);
    let mut lines = Vec::new();
    let Some(text) = text else {
        return (lines, anchors);
    };

    // Expand strings to single characters, each with its own ID
    let mut chars: Vec<SeqItem<Option<TextValue>>> = Vec::new();
    for (item, deleted) in &text.items {
        let pieces: Vec<Option<TextValue>> = if *deleted > 0 {
            (0..*deleted)
                .map(|_| Some(TextValue::Str(String::new())))
                .collect()
        } else {
            match &item.value {
                TextValue::Format(f) => vec![Some(TextValue::Format(*f))],
                TextValue::Str(s) => s
                    .chars()
                    .map(|c| Some(TextValue::Str(c.to_string())))
                    .collect(),
            }
        };
        if pieces.is_empty() {
            continue;
        }
        let n = pieces.len();
        let mut id = item.id;
        let mut left = item.left;
        for (i, p) in pieces.into_iter().enumerate() {
            let right = if i + 1 < n {
                CrdtId(id.0, id.1 + 1)
            } else {
                item.right
            };
            chars.push(SeqItem {
                id,
                left,
                right,
                value: p,
            });
            left = id;
            id = right;
        }
    }
    // Later duplicates replace earlier ones, as in a dict
    let mut dedup: HashMap<CrdtId, usize> = HashMap::new();
    for (i, c) in chars.iter().enumerate() {
        dedup.insert(c.id, i);
    }
    let chars: Vec<SeqItem<Option<TextValue>>> = {
        let mut keep: Vec<usize> = dedup.values().copied().collect();
        keep.sort();
        keep.into_iter().map(|i| chars[i].clone()).collect()
    };
    let order = toposort(&chars);
    let mut keys: std::collections::VecDeque<usize> = order.into_iter().collect();

    let is_newline = |i: usize| matches!(&chars[i].value, Some(TextValue::Str(s)) if s == "\n");
    let mut baseline = text.pos_y;
    let mut prev_style: Option<u8> = None;
    let mut bold = false;
    anchors.insert(TEXT_START_ANCHOR, text.pos_y - 88.0);
    while !keys.is_empty() {
        let start_id = if is_newline(keys[0]) {
            chars[keys.pop_front().unwrap()].id
        } else {
            END_MARKER
        };
        let mut para: Vec<(char, bool, CrdtId)> = Vec::new();
        while let Some(&k) = keys.front() {
            match &chars[k].value {
                Some(TextValue::Str(s)) if s == "\n" => break,
                Some(TextValue::Str(s)) => para.extend(s.chars().map(|c| (c, bold, chars[k].id))),
                // Inline formatting: 1 starts bold, 2 ends it (3 and 4 are
                // italics, which we have no font for)
                Some(TextValue::Format(1)) => bold = true,
                Some(TextValue::Format(2)) => bold = false,
                _ => {}
            }
            keys.pop_front();
        }
        let style = text.styles.get(&start_id).copied().unwrap_or(1);
        let ps = para_style(style);
        baseline += match prev_style {
            Some(prev) => para_distance(prev, style),
            None => first_baseline(style),
        };
        prev_style = Some(style);
        anchors.insert(start_id, baseline - ANCHOR_ABOVE_BASELINE);
        // Drawings anchored to the end of the text sit where the last
        // paragraph starts (measured against the tablet)
        anchors.insert(TEXT_END_ANCHOR, baseline - ANCHOR_ABOVE_BASELINE);

        // Tabs and other control characters show as spaces
        for c in &mut para {
            if c.0.is_control() {
                c.0 = ' ';
            }
        }
        let first = para.iter().position(|c| c.0 != ' ').unwrap_or(para.len());
        let last = para
            .iter()
            .rposition(|c| c.0 != ' ')
            .map_or(first, |i| i + 1);
        for c in &para[..first] {
            anchors.insert(c.2, baseline - ANCHOR_ABOVE_BASELINE);
        }
        let para = &para[first..last];
        let font_of = |b: bool| {
            if b && ps.font == super::Font::Sans {
                super::Font::SansBold
            } else {
                ps.font
            }
        };
        let set: Vec<(char, super::Font)> = para.iter().map(|c| (c.0, font_of(c.1))).collect();
        let x0 = text.pos_x + TEXT_PAD + ps.indent;
        let ranges = wrap(&set, ps.size, text.width - TEXT_PAD - ps.indent);
        let mut line_baseline = baseline;
        for (n, range) in ranges.iter().enumerate() {
            if n > 0 {
                line_baseline += ps.pitch;
            }
            for c in &para[range.clone()] {
                anchors.insert(c.2, line_baseline - ANCHOR_ABOVE_BASELINE);
            }
            // One run of text per font
            let mut x = x0;
            let mut i = range.start;
            let end = set[..range.end]
                .iter()
                .rposition(|c| c.0 != ' ')
                .map_or(range.start, |e| e + 1);
            while i < end {
                let font = set[i].1;
                let mut j = i;
                while j < end && set[j].1 == font {
                    j += 1;
                }
                let run: String = set[i..j].iter().map(|c| c.0).collect();
                let w = super::fonts::text_width(font, ps.size, &run);
                lines.push(TextLine {
                    x,
                    y: line_baseline,
                    text: run,
                    size: ps.size,
                    font,
                });
                x += w;
                i = j;
            }
        }
        if !para.is_empty() {
            if let Some((mark, font, dx)) = ps.marker {
                lines.push(TextLine {
                    x: text.pos_x + TEXT_PAD + dx,
                    y: baseline,
                    text: mark.into(),
                    size: ps.size,
                    font,
                });
                if style == 7 {
                    lines.push(TextLine {
                        x: text.pos_x + TEXT_PAD + dx + 4.0,
                        y: baseline,
                        text: "×".into(),
                        size: ps.size,
                        font: super::Font::Sans,
                    });
                }
            }
        }
        baseline = line_baseline;
    }
    (lines, anchors)
}

fn read_v6(data: &[u8]) -> Result<PageContent, RenderError> {
    if data.len() < HEADER_LEN {
        return Err(RenderError("Could not read page: truncated header".into()));
    }
    let mut nodes: HashMap<CrdtId, Node> = HashMap::from([(ROOT_NODE, Node::default())]);
    let mut root_text: Option<RootText> = None;
    let mut pos = HEADER_LEN;
    while pos + 8 <= data.len() {
        let len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let current_version = data[pos + 6];
        let block_type = data[pos + 7];
        let start = pos + 8;
        let end = start.saturating_add(len).min(data.len());
        pos = start.saturating_add(len);
        let mut r = Reader { data: &data[..end], pos: start };
        let result: R<()> = (|| {
            match block_type {
                0x01 => {
                    let tree_id = r.id(1)?;
                    let _node_id = r.id(2)?;
                    let _is_update = r.bool(3)?;
                    let _parent = r.subblock(4, |s| s.id(1))?;
                    nodes.entry(tree_id).or_default();
                }
                0x02 => {
                    let node_id = r.id(1)?;
                    let _label = r.lww(2, |s| s.string(2))?;
                    let _visible = r.lww(3, |s| s.bool(2))?;
                    let (mut anchor_id, mut origin_x) = (None, None);
                    if r.remaining() > 0 {
                        anchor_id = Some(r.lww(7, |s| s.id(2))?);
                        let _type = r.lww(8, |s| s.byte(2))?;
                        let _threshold = r.lww(9, |s| s.float(2))?;
                        origin_x = Some(r.lww(10, |s| s.float(2))?);
                    }
                    if let Some(node) = nodes.get_mut(&node_id) {
                        node.anchor_id = anchor_id;
                        node.anchor_origin_x = origin_x;
                    }
                }
                0x03..=0x06 | 0x08 => {
                    let parent = r.id(1)?;
                    let id = r.id(2)?;
                    let left = r.id(3)?;
                    let right = r.id(4)?;
                    let _deleted = r.int(5)?;
                    let value = if r.has_subblock(6) {
                        r.subblock(6, |s| {
                            let _item_type = s.u8()?;
                            Ok(match block_type {
                                0x03 => SceneValue::Glyph(read_glyph(s)?),
                                0x04 => SceneValue::Group(s.id(2)?),
                                0x05 => SceneValue::Line(read_line(s, current_version)?),
                                _ => SceneValue::None,
                            })
                        })?
                    } else {
                        SceneValue::None
                    };
                    if block_type == 0x04 {
                        match &value {
                            SceneValue::Group(g) if nodes.contains_key(g) => {}
                            _ => return Ok(()),
                        }
                    }
                    if !matches!(block_type, 0x03..=0x05) {
                        return Ok(());
                    }
                    match nodes.get_mut(&parent) {
                        Some(node) => node.children.push(SeqItem { id, left, right, value }),
                        None => log::debug!("Item {id:?} has an unknown parent {parent:?}"),
                    }
                }
                0x07 => {
                    root_text = Some(read_root_text(&mut r)?);
                }
                _ => {}
            }
            Ok(())
        })();
        if let Err(Malformed(e)) = result {
            log::warn!("Error reading block of type {block_type:#x}: {e}");
        }
    }

    let (text, anchors) = layout_text(root_text.as_ref());
    let mut content = PageContent { strokes: Vec::new(), highlights: Vec::new(), text };
    let mut visiting = HashSet::new();
    walk(&nodes, ROOT_NODE, 0.0, 0.0, &anchors, &mut content, &mut visiting);
    Ok(content)
}

fn walk(
    nodes: &HashMap<CrdtId, Node>,
    id: CrdtId,
    ox: f64,
    oy: f64,
    anchors: &HashMap<CrdtId, f64>,
    out: &mut PageContent,
    visiting: &mut HashSet<CrdtId>,
) {
    let Some(node) = nodes.get(&id) else { return };
    if !visiting.insert(id) {
        return; // A cycle
    }
    let (mut ox, mut oy) = (ox, oy);
    if let (Some(a), Some(x)) = (node.anchor_id, node.anchor_origin_x) {
        ox += x;
        oy += anchors.get(&a).copied().unwrap_or(0.0);
    }
    // Later duplicates replace earlier ones, as in a dict
    let mut last: HashMap<CrdtId, usize> = HashMap::new();
    for (i, c) in node.children.iter().enumerate() {
        last.insert(c.id, i);
    }
    let children: Vec<&SeqItem<SceneValue>> =
        node.children.iter().enumerate().filter(|(i, c)| last[&c.id] == *i).map(|(_, c)| c).collect();
    let owned: Vec<SeqItem<()>> = children.iter().map(|c| SeqItem { id: c.id, left: c.left, right: c.right, value: () }).collect();
    for i in toposort(&owned) {
        match &children[i].value {
            SceneValue::Group(g) => walk(nodes, *g, ox, oy, anchors, out, visiting),
            SceneValue::Line(s) => {
                let mut s = s.clone();
                for p in &mut s.points {
                    p.x += ox;
                    p.y += oy;
                }
                out.strokes.push(s);
            }
            SceneValue::Glyph(h) => {
                let mut h = h.clone();
                for r in &mut h.rects {
                    r.0 += ox;
                    r.1 += oy;
                }
                out.highlights.push(h);
            }
            SceneValue::None => {}
        }
    }
    visiting.remove(&id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::Font;

    #[test]
    fn wraps_after_spaces_and_inside_long_words() {
        let text = "war vor Corona verboten, weil die PT unmittelbar vorort sein musste und nicht vertreten werden konnte";
        let chars: Vec<(char, Font)> = text.chars().map(|c| (c, Font::Sans)).collect();
        let lines: Vec<String> = wrap(&chars, BODY_SIZE, 1152.0 - TEXT_PAD - BULLET_INDENT)
            .into_iter()
            .map(|r| {
                chars[r]
                    .iter()
                    .map(|c| c.0)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect();
        // Where the tablet breaks it
        assert_eq!(
            lines,
            [
                "war vor Corona verboten, weil die PT unmittelbar vorort sein musste und",
                "nicht vertreten werden konnte"
            ]
        );

        let long: Vec<(char, Font)> = "x".repeat(200).chars().map(|c| (c, Font::Sans)).collect();
        let lines = wrap(&long, BODY_SIZE, 500.0);
        assert!(lines.len() > 1);
        assert_eq!(lines.iter().map(|r| r.len()).sum::<usize>(), 200);
        assert!(wrap(&[], BODY_SIZE, 500.0).is_empty());
    }
}

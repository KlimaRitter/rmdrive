//! The fonts for typed text, embedded in PDFs as subsets (only the glyphs
//! used).  Headings are set in EB Garamond, other text in Noto Sans, both
//! under the SIL Open Font License; their licences are next to the files.

use std::collections::BTreeMap;

use subsetter::GlyphRemapper;

static SERIF: &[u8] = include_bytes!("../../assets/fonts/EBGaramond-Regular.ttf");
static SANS: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Regular.ttf");
static SANS_BOLD: &[u8] = include_bytes!("../../assets/fonts/NotoSans-Bold.ttf");

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FontKind {
    Serif,
    Sans,
    SansBold,
}

impl FontKind {
    pub fn data(self) -> &'static [u8] {
        match self {
            FontKind::Serif => SERIF,
            FontKind::Sans => SANS,
            FontKind::SansBold => SANS_BOLD,
        }
    }
    pub fn resource_name(self) -> &'static str {
        match self {
            FontKind::Serif => "RmSerif",
            FontKind::Sans => "RmSans",
            FontKind::SansBold => "RmSansBold",
        }
    }
    pub fn base_name(self) -> &'static str {
        match self {
            FontKind::Serif => "EBGaramond-Regular",
            FontKind::Sans => "NotoSans-Regular",
            FontKind::SansBold => "NotoSans-Bold",
        }
    }
}

/// How wide `text` is when set in `kind` at `size` (same units as `size`).
/// Kerning is left out, as in the PDF, where glyphs are placed one by one.
pub fn text_width(kind: FontKind, size: f64, text: &str) -> f64 {
    thread_local! {
        static FACES: std::cell::RefCell<BTreeMap<FontKind, Option<ttf_parser::Face<'static>>>> = Default::default();
    }
    FACES.with(|faces| {
        let mut faces = faces.borrow_mut();
        let face = faces
            .entry(kind)
            .or_insert_with(|| ttf_parser::Face::parse(kind.data(), 0).ok());
        let Some(face) = face.as_ref() else {
            return 0.0;
        };
        let upem = face.units_per_em() as f64;
        let units: f64 = text
            .chars()
            .map(|c| {
                face.glyph_index(c)
                    .and_then(|g| face.glyph_hor_advance(g))
                    .unwrap_or(0) as f64
            })
            .sum();
        units * size / upem
    })
}

/// Glyphs used so far, per font: new glyph ID -> (old glyph ID, text).
#[derive(Default)]
pub struct FontSet {
    used: BTreeMap<FontKind, (GlyphRemapper, BTreeMap<u16, String>)>,
}

/// An embedded font, ready to write into a PDF.
pub struct EmbeddedFont {
    pub kind: FontKind,
    pub file: Vec<u8>,
    /// When the whole font is embedded: CID -> glyph ID, as a stream
    pub cid_to_gid: Option<Vec<u8>>,
    /// (new glyph ID, width in thousandths of an em)
    pub widths: Vec<(u16, f64)>,
    pub to_unicode: Vec<(u16, String)>,
    pub bbox: [f64; 4],
    pub ascent: f64,
    pub descent: f64,
    pub cap_height: f64,
    pub italic_angle: f64,
}

impl FontSet {
    /// The glyphs of `text` as a hex string of 2-byte glyph IDs (Identity-H).
    pub fn encode(&mut self, kind: FontKind, text: &str) -> String {
        let face = ttf_parser::Face::parse(kind.data(), 0).ok();
        let (remapper, unicode) = self.used.entry(kind).or_insert_with(|| (GlyphRemapper::new(), BTreeMap::new()));
        let mut hex = String::new();
        for c in text.chars() {
            let gid = face.as_ref().and_then(|f| f.glyph_index(c)).map(|g| g.0).unwrap_or(0);
            let new = remapper.remap(gid);
            if gid != 0 {
                unicode.entry(new).or_insert_with(|| c.to_string());
            }
            hex.push_str(&format!("{new:04X}"));
        }
        hex
    }

    pub fn embed(&self) -> Vec<EmbeddedFont> {
        let mut out = Vec::new();
        for (kind, (remapper, unicode)) in &self.used {
            let data = kind.data();
            let Ok(face) = ttf_parser::Face::parse(data, 0) else { continue };
            let (file, cid_to_gid) = match subsetter::subset(data, 0, remapper) {
                Ok(f) => (f, None),
                Err(e) => {
                    log::warn!("Could not subset {}: {e}; embedding all of it", kind.base_name());
                    let map: Vec<u8> = remapper.remapped_gids().flat_map(|g| g.to_be_bytes()).collect();
                    (data.to_vec(), Some(map))
                }
            };
            let upem = face.units_per_em() as f64;
            let scale = 1000.0 / upem;
            let widths = remapper
                .remapped_gids()
                .enumerate()
                .map(|(new, old)| {
                    let w = face.glyph_hor_advance(ttf_parser::GlyphId(old)).unwrap_or(0) as f64;
                    (new as u16, w * scale)
                })
                .collect();
            let b = face.global_bounding_box();
            out.push(EmbeddedFont {
                kind: *kind,
                file,
                cid_to_gid,
                widths,
                to_unicode: unicode.iter().map(|(g, s)| (*g, s.clone())).collect(),
                bbox: [b.x_min as f64 * scale, b.y_min as f64 * scale, b.x_max as f64 * scale, b.y_max as f64 * scale],
                ascent: face.ascender() as f64 * scale,
                descent: face.descender() as f64 * scale,
                cap_height: face.capital_height().unwrap_or(face.ascender()) as f64 * scale,
                italic_angle: face.italic_angle() as f64,
            });
        }
        out
    }
}

pub fn to_unicode_cmap(entries: &[(u16, String)]) -> Vec<u8> {
    let mut s = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    for chunk in entries.chunks(100) {
        s.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for (gid, text) in chunk {
            let utf16: String = text.encode_utf16().map(|u| format!("{u:04X}")).collect();
            s.push_str(&format!("<{gid:04X}> <{utf16}>\n"));
        }
        s.push_str("endbfchar\n");
    }
    s.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    s.into_bytes()
}

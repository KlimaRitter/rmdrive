//! Putting a PDF together: our drawings, on pages of their own or on top of
//! the pages of an existing PDF.

use std::io::Write;

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

use super::canvas::{Resources, Used};
use super::fonts::{to_unicode_cmap, FontKind};
use super::Planned;

/// A drawn page (or the drawing to put on a page of the base PDF).
pub struct Overlay {
    pub width: f64,
    pub height: f64,
    pub content: Vec<u8>,
    pub used: Used,
}

pub struct BasePdf {
    doc: Document,
    pages: Vec<ObjectId>,
}

fn num(o: &Object) -> Option<f64> {
    match o {
        Object::Integer(i) => Some(*i as f64),
        Object::Real(r) => Some(*r as f64),
        _ => None,
    }
}

fn real(v: f64) -> Object {
    if v.fract() == 0.0 && v.abs() < 1e9 {
        Object::Integer(v as i64)
    } else {
        Object::Real(v as f32)
    }
}

impl BasePdf {
    pub fn load(data: &[u8]) -> Result<BasePdf, String> {
        let doc = Document::load_mem(data).map_err(|e| e.to_string())?;
        let pages: Vec<ObjectId> = doc.get_pages().values().copied().collect();
        if pages.is_empty() {
            return Err("no pages".into());
        }
        Ok(BasePdf { doc, pages })
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// An attribute of a page, looked up through its parents if inherited.
    fn inherited(&self, page: ObjectId, key: &[u8]) -> Option<Object> {
        let mut dict = self.doc.get_dictionary(page).ok()?;
        for _ in 0..32 {
            if let Ok(v) = dict.get(key) {
                return Some(match v {
                    Object::Reference(id) => self.doc.get_object(*id).ok()?.clone(),
                    other => other.clone(),
                });
            }
            let parent = dict.get(b"Parent").ok()?.as_reference().ok()?;
            dict = self.doc.get_dictionary(parent).ok()?;
        }
        None
    }

    fn rect(&self, page: ObjectId, key: &[u8]) -> Option<[f64; 4]> {
        let arr = match self.inherited(page, key)? {
            Object::Array(a) => a,
            _ => return None,
        };
        let mut v = Vec::new();
        for o in arr {
            let o = match o {
                Object::Reference(id) => self.doc.get_object(id).ok()?.clone(),
                o => o,
            };
            v.push(num(&o)?);
        }
        if v.len() != 4 {
            return None;
        }
        Some([v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
    }

    pub fn media_box(&self, index: usize) -> [f64; 4] {
        self.rect(self.pages[index], b"MediaBox").unwrap_or([0.0, 0.0, 612.0, 792.0])
    }

    /// The visible area of a page: its CropBox, within its MediaBox.
    pub fn visible_box(&self, index: usize) -> [f64; 4] {
        let media = self.media_box(index);
        match self.rect(self.pages[index], b"CropBox") {
            None => media,
            Some(c) => [media[0].max(c[0]), media[1].max(c[1]), media[2].min(c[2]), media[3].min(c[3])],
        }
    }

    pub fn rotation(&self, index: usize) -> i64 {
        self.inherited(self.pages[index], b"Rotate").and_then(|o| num(&o)).unwrap_or(0.0) as i64
    }
}

fn flate(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = e.write_all(data);
    e.finish().unwrap_or_default()
}

fn compressed_stream(mut dict: Dictionary, data: &[u8]) -> Stream {
    dict.set("Filter", "FlateDecode");
    let mut s = Stream::new(dict, flate(data));
    s.allows_compression = false;
    s
}

/// The shared resources, written into the document.
struct WrittenResources {
    gstates: Vec<ObjectId>,
    fonts: Vec<(FontKind, ObjectId)>,
    images: Vec<ObjectId>,
    helvetica: Option<ObjectId>,
}

fn write_resources(doc: &mut Document, res: Resources) -> WrittenResources {
    let gstates = res
        .gstates
        .iter()
        .map(|g| {
            let mut d = dictionary! {
                "Type" => "ExtGState",
                "CA" => real(g.stroke_alpha),
                "ca" => real(g.fill_alpha),
            };
            d.set("BM", Object::Name(if g.multiply { b"Multiply".to_vec() } else { b"Normal".to_vec() }));
            doc.add_object(d)
        })
        .collect();

    let mut fonts = Vec::new();
    for f in res.fonts.embed() {
        let file = doc.add_object(compressed_stream(dictionary! {"Length1" => f.file.len() as i64}, &f.file));
        let descriptor = doc.add_object(dictionary! {
            "Type" => "FontDescriptor",
            "FontName" => Object::Name(format!("RMDRIV+{}", f.kind.base_name()).into_bytes()),
            "Flags" => 32,
            "FontBBox" => f.bbox.iter().map(|v| real(v.round())).collect::<Vec<_>>(),
            "ItalicAngle" => real(f.italic_angle),
            "Ascent" => real(f.ascent.round()),
            "Descent" => real(f.descent.round()),
            "CapHeight" => real(f.cap_height.round()),
            "StemV" => 80,
            "FontFile2" => file,
        });
        let mut w = Vec::new();
        for (gid, width) in &f.widths {
            w.push(Object::Integer(*gid as i64));
            w.push(Object::Array(vec![real(width.round())]));
        }
        let mut cid = dictionary! {
            "Type" => "Font",
            "Subtype" => "CIDFontType2",
            "BaseFont" => Object::Name(format!("RMDRIV+{}", f.kind.base_name()).into_bytes()),
            "CIDSystemInfo" => dictionary! {
                "Registry" => Object::string_literal("Adobe"),
                "Ordering" => Object::string_literal("Identity"),
                "Supplement" => 0,
            },
            "FontDescriptor" => descriptor,
            "W" => w,
        };
        match &f.cid_to_gid {
            Some(map) => {
                let s = doc.add_object(compressed_stream(Dictionary::new(), map));
                cid.set("CIDToGIDMap", s);
            }
            None => cid.set("CIDToGIDMap", "Identity"),
        }
        let cid = doc.add_object(cid);
        let to_unicode = doc.add_object(compressed_stream(Dictionary::new(), &to_unicode_cmap(&f.to_unicode)));
        let font = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type0",
            "BaseFont" => Object::Name(format!("RMDRIV+{}", f.kind.base_name()).into_bytes()),
            "Encoding" => "Identity-H",
            "DescendantFonts" => vec![Object::Reference(cid)],
            "ToUnicode" => to_unicode,
        });
        fonts.push((f.kind, font));
    }

    let images = res
        .images
        .iter()
        .map(|img| {
            let mut d = dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => img.width as i64,
                "Height" => img.height as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
            };
            if let Some(alpha) = &img.alpha {
                let smask = doc.add_object(compressed_stream(
                    dictionary! {
                        "Type" => "XObject",
                        "Subtype" => "Image",
                        "Width" => img.width as i64,
                        "Height" => img.height as i64,
                        "ColorSpace" => "DeviceGray",
                        "BitsPerComponent" => 8,
                    },
                    alpha,
                ));
                d.set("SMask", smask);
            }
            doc.add_object(compressed_stream(d, &img.rgb))
        })
        .collect();

    let helvetica = res.helvetica.then(|| {
        doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
            "Encoding" => "WinAnsiEncoding",
        })
    });
    WrittenResources { gstates, fonts, images, helvetica }
}

fn resource_dict(used: &Used, w: &WrittenResources) -> Dictionary {
    let mut r = Dictionary::new();
    if !used.gstates.is_empty() {
        let mut d = Dictionary::new();
        for (name, i) in &used.gstates {
            d.set(name.as_bytes().to_vec(), w.gstates[*i]);
        }
        r.set("ExtGState", d);
    }
    let mut fonts = Dictionary::new();
    for (name, kind) in &used.fonts {
        if let Some((_, id)) = w.fonts.iter().find(|(k, _)| k == kind) {
            fonts.set(name.as_bytes().to_vec(), *id);
        }
    }
    if used.helvetica {
        if let Some(id) = w.helvetica {
            fonts.set("RmHelv", id);
        }
    }
    if !fonts.is_empty() {
        r.set("Font", fonts);
    }
    if !used.images.is_empty() {
        let mut d = Dictionary::new();
        for (name, i) in &used.images {
            d.set(name.as_bytes().to_vec(), w.images[*i]);
        }
        r.set("XObject", d);
    }
    r.set("ProcSet", vec![Object::Name(b"PDF".to_vec()), Object::Name(b"Text".to_vec()), Object::Name(b"ImageC".to_vec())]);
    r
}

/// The value of `key` in a dictionary, following a reference.
fn resolved(doc: &Document, dict: &Dictionary, key: &[u8]) -> Option<Object> {
    match dict.get(key).ok()? {
        Object::Reference(id) => doc.get_object(*id).ok().cloned(),
        o => Some(o.clone()),
    }
}

/// Copy the attributes a page inherits from its parents onto the page
/// itself, so the page tree can be rebuilt.
fn flatten_inherited(doc: &Document, page: ObjectId) -> Dictionary {
    let mut dict = doc.get_dictionary(page).cloned().unwrap_or_default();
    for key in [&b"Resources"[..], b"MediaBox", b"CropBox", b"Rotate"] {
        if dict.has(key) {
            continue;
        }
        let mut parent = dict.get(b"Parent").ok().and_then(|p| p.as_reference().ok());
        for _ in 0..32 {
            let Some(pid) = parent else { break };
            let Ok(pd) = doc.get_dictionary(pid) else { break };
            if let Ok(v) = pd.get(key) {
                dict.set(key.to_vec(), v.clone());
                break;
            }
            parent = pd.get(b"Parent").ok().and_then(|p| p.as_reference().ok());
        }
    }
    dict
}

pub fn assemble(base: Option<BasePdf>, plan: Vec<Planned>, res: Resources) -> Result<Vec<u8>, String> {
    let (mut doc, base_pages) = match base {
        Some(b) => (b.doc, b.pages),
        None => (Document::with_version("1.7"), Vec::new()),
    };
    let written = write_resources(&mut doc, res);
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    let mut used_base = std::collections::HashSet::new();
    let mut overlay_n = 0;

    for entry in plan {
        match entry {
            Planned::New(ov) => {
                let content = doc.add_object(compressed_stream(Dictionary::new(), &ov.content));
                let page = doc.add_object(dictionary! {
                    "Type" => "Page",
                    "Parent" => pages_id,
                    "MediaBox" => vec![real(0.0), real(0.0), real(ov.width), real(ov.height)],
                    "Contents" => content,
                    "Resources" => resource_dict(&ov.used, &written),
                });
                kids.push(Object::Reference(page));
            }
            Planned::Base { index, overlay, new_box } => {
                let original = base_pages[index];
                let mut dict = flatten_inherited(&doc, original);
                dict.set("Parent", pages_id);
                // The same PDF page shown twice gets a copy of its own
                let page_id = if used_base.insert(index) { original } else { doc.new_object_id() };
                if let Some(ov) = overlay {
                    let media = {
                        let m = resolved(&doc, &dict, b"MediaBox");
                        let v: Vec<f64> = match m {
                            Some(Object::Array(a)) => a.iter().filter_map(num).collect(),
                            _ => vec![],
                        };
                        if v.len() == 4 {
                            [v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])]
                        } else {
                            [0.0, 0.0, 612.0, 792.0]
                        }
                    };
                    let (x0, y0) = match new_box {
                        Some(nb) => {
                            // Make room for handwriting beside the page
                            dict.set(
                                "MediaBox",
                                vec![
                                    real(media[0].min(nb[0])),
                                    real(media[1].min(nb[1])),
                                    real(media[2].max(nb[2])),
                                    real(media[3].max(nb[3])),
                                ],
                            );
                            dict.set("CropBox", nb.iter().map(|v| real(*v)).collect::<Vec<_>>());
                            (nb[0], nb[1])
                        }
                        None => (media[0], media[1]),
                    };
                    // The drawing, as a form placed over the page
                    let form = doc.add_object(compressed_stream(
                        dictionary! {
                            "Type" => "XObject",
                            "Subtype" => "Form",
                            "BBox" => vec![real(0.0), real(0.0), real(ov.width), real(ov.height)],
                            "Resources" => resource_dict(&ov.used, &written),
                        },
                        &ov.content,
                    ));
                    let name = format!("RmOverlay{overlay_n}");
                    overlay_n += 1;
                    let mut resources = match resolved(&doc, &dict, b"Resources") {
                        Some(Object::Dictionary(d)) => d,
                        _ => Dictionary::new(),
                    };
                    let mut xobjects = match resolved(&doc, &resources, b"XObject") {
                        Some(Object::Dictionary(d)) => d,
                        _ => Dictionary::new(),
                    };
                    xobjects.set(name.as_bytes().to_vec(), form);
                    resources.set("XObject", xobjects);
                    dict.set("Resources", resources);

                    let mut contents = vec![Object::Reference(doc.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec())))];
                    match dict.get(b"Contents").ok().cloned() {
                        Some(Object::Array(a)) => contents.extend(a),
                        Some(Object::Reference(id)) => match doc.get_object(id) {
                            Ok(Object::Array(a)) => contents.extend(a.clone()),
                            _ => contents.push(Object::Reference(id)),
                        },
                        _ => {}
                    }
                    let tail = format!("\nQ\nq 1 0 0 1 {} {} cm /{} Do Q\n", fmt(x0), fmt(y0), name);
                    contents.push(Object::Reference(doc.add_object(Stream::new(Dictionary::new(), tail.into_bytes()))));
                    dict.set("Contents", contents);
                }
                doc.objects.insert(page_id, Object::Dictionary(dict));
                kids.push(Object::Reference(page_id));
            }
        }
    }

    let count = kids.len() as i64;
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type" => "Pages", "Kids" => kids, "Count" => count}));
    let catalog_id = match doc.trailer.get(b"Root").ok().and_then(|r| r.as_reference().ok()) {
        Some(id) if doc.get_dictionary(id).is_ok() => id,
        _ => {
            let id = doc.add_object(dictionary! {"Type" => "Catalog"});
            doc.trailer.set("Root", id);
            id
        }
    };
    {
        let catalog = doc.get_dictionary_mut(catalog_id).map_err(|e| e.to_string())?;
        catalog.set("Pages", pages_id);
        // Outlines and named destinations may point to pages that are gone
        catalog.remove(b"Outlines");
        catalog.remove(b"Dests");
        catalog.remove(b"StructTreeRoot");
    }
    doc.prune_objects();
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn fmt(v: f64) -> String {
    let s = format!("{:.4}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() || s == "-0" {
        "0".into()
    } else {
        s.to_string()
    }
}

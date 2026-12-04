//! Making a document's files safe(r) to share in a public bug report,
//! while keeping what the renderer needs to show the same problem.
//!
//! Always: no name, folder, dates, tags, book title or author, page
//! thumbnails, or handwriting recognition.  On request: typed and
//! highlighted text replaced letter by letter (keeping each letter's byte
//! length, so the page files stay valid and the layout stays put), the
//! PDF's pages emptied (keeping their sizes and rotation), and only some
//! pages kept.  Handwriting itself stays: it is what gets drawn.

use std::collections::{BTreeSet, HashMap};

use lopdf::{Dictionary, Document, Object, Stream};
use serde_json::{json, Value};

use crate::render;

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub hide_text: bool,
    pub blank_pdf: bool,
    /// Page numbers (from 1, as in rM Drive's PDF) to keep; empty keeps all
    pub pages: BTreeSet<usize>,
}

impl Options {
    pub fn from_json(v: &Value) -> Options {
        Options {
            hide_text: v["hide_text"].as_bool().unwrap_or(false),
            blank_pdf: v["blank_pdf"].as_bool().unwrap_or(false),
            pages: parse_pages(v["pages"].as_str().unwrap_or("")).unwrap_or_default(),
        }
    }
}

/// "3, 5-7" as page numbers; an error names what couldn't be read.
pub fn parse_pages(text: &str) -> Result<BTreeSet<usize>, String> {
    let mut pages = BTreeSet::new();
    for part in text.split([',', ';', ' ']).map(str::trim).filter(|p| !p.is_empty()) {
        let bad = || format!("\u{201C}{part}\u{201D} isn't a page number or range like 5-7");
        match part.split_once(['-', '\u{2013}']) {
            Some((a, b)) => {
                let (a, b): (usize, usize) = (a.trim().parse().map_err(|_| bad())?, b.trim().parse().map_err(|_| bad())?);
                if a == 0 || b < a || b - a > 10_000 {
                    return Err(bad());
                }
                pages.extend(a..=b);
            }
            None => {
                let n: usize = part.parse().map_err(|_| bad())?;
                if n == 0 {
                    return Err(bad());
                }
                pages.insert(n);
            }
        }
    }
    Ok(pages)
}

/// Files that only say what's on the pages, and aren't needed to draw them
fn is_dropped(name: &str, opts: &Options) -> bool {
    let folder = name.split('/').next().unwrap_or("");
    folder.ends_with(".thumbnails")
        || folder.ends_with(".textconversion")
        || folder.ends_with(".highlights")
        || (opts.blank_pdf && (name.ends_with(".epub") || name.ends_with(".epubindex")))
}

/// A letter with the same UTF-8 length, so nothing around it moves.
fn placeholder(c: char) -> char {
    if c.is_whitespace() || c.is_ascii_punctuation() {
        return c;
    }
    match c.len_utf8() {
        1 if c.is_ascii_digit() => '0',
        1 if c.is_ascii_uppercase() => 'X',
        1 => 'x',
        2 => 'ä',
        3 => 'ẋ',
        _ => '𝑥',
    }
}

fn hide_text_in_page(data: &mut [u8]) {
    for (pos, len) in render::lines::text_spans(data) {
        let Some(bytes) = data.get(pos..pos + len) else { continue };
        let Ok(text) = std::str::from_utf8(bytes) else {
            // Not text after all: blank it byte for byte
            data[pos..pos + len].iter_mut().for_each(|b| *b = b'x');
            continue;
        };
        let hidden: String = text.chars().map(placeholder).collect();
        debug_assert_eq!(hidden.len(), len);
        data[pos..pos + len].copy_from_slice(hidden.as_bytes());
    }
}

fn scrub_metadata(data: &[u8]) -> Vec<u8> {
    let Ok(Value::Object(mut m)) = serde_json::from_slice::<Value>(data) else { return data.to_vec() };
    m.insert("visibleName".into(), json!("Document"));
    m.insert("parent".into(), json!(""));
    for key in ["lastModified", "createdTime", "lastOpened", "lastOpenedPage"] {
        if m.contains_key(key) {
            m.insert(key.into(), json!("0"));
        }
    }
    m.remove("tags");
    serde_json::to_vec_pretty(&Value::Object(m)).unwrap_or_default()
}

fn scrub_content(data: &[u8]) -> Vec<u8> {
    let Ok(Value::Object(mut c)) = serde_json::from_slice::<Value>(data) else { return data.to_vec() };
    for key in ["tags", "pageTags", "fileTags"] {
        if c.contains_key(key) {
            c.insert(key.into(), json!([]));
        }
    }
    if c.contains_key("documentMetadata") {
        c.insert("documentMetadata".into(), json!({}));
    }
    c.remove("lastOpenedPage");
    serde_json::to_vec_pretty(&Value::Object(c)).unwrap_or_default()
}

/// An attribute of a page, looking up its parents for inherited ones.
fn page_attr(doc: &Document, page: &Dictionary, key: &[u8]) -> Option<Object> {
    let mut dict = page.clone();
    for _ in 0..32 {
        if let Ok(v) = dict.get(key) {
            return Some(v.clone());
        }
        let parent = dict.get(b"Parent").ok()?.as_reference().ok()?;
        dict = doc.get_dictionary(parent).ok()?.clone();
    }
    None
}

/// Empty the given pages (from 0) of a PDF, keeping their size and
/// rotation; with `None`, all of them.  Whatever only those pages used
/// (fonts, pictures) goes too.
pub fn blank_pdf_pages(pdf: &[u8], pages: Option<&BTreeSet<usize>>) -> Result<Vec<u8>, String> {
    let mut doc = Document::load_mem(pdf).map_err(|e| format!("Could not read the PDF: {e}"))?;
    let ids: Vec<_> = doc.get_pages().into_values().collect();
    for (i, id) in ids.into_iter().enumerate() {
        if pages.is_some_and(|p| !p.contains(&i)) {
            continue;
        }
        let Ok(page) = doc.get_dictionary(id).cloned() else { continue };
        let mut fresh = Dictionary::new();
        fresh.set("Type", Object::Name(b"Page".to_vec()));
        if let Ok(parent) = page.get(b"Parent") {
            fresh.set("Parent", parent.clone());
        }
        for key in [&b"MediaBox"[..], b"CropBox", b"Rotate", b"UserUnit"] {
            if let Some(v) = page_attr(&doc, &page, key) {
                let v = match v {
                    Object::Reference(r) => doc.get_object(r).cloned().unwrap_or(Object::Null),
                    v => v,
                };
                fresh.set(key.to_vec(), v);
            }
        }
        fresh.set("Resources", Object::Dictionary(Dictionary::new()));
        let contents = doc.add_object(Stream::new(Dictionary::new(), Vec::new()));
        fresh.set("Contents", Object::Reference(contents));
        doc.objects.insert(id, Object::Dictionary(fresh));
    }
    // Nothing that described the document's text or outline
    if let Ok(catalog) = doc.catalog_mut() {
        for key in [&b"Outlines"[..], b"Names", b"StructTreeRoot", b"AcroForm", b"Metadata", b"PageLabels"] {
            if pages.is_none() {
                catalog.remove(key);
            }
        }
    }
    if let Ok(info) = doc.trailer.get(b"Info").and_then(Object::as_reference) {
        doc.objects.insert(info, Object::Dictionary(Dictionary::new()));
    }
    doc.prune_objects();
    let mut out = Vec::new();
    doc.save_to(&mut out).map_err(|e| format!("Could not write the PDF: {e}"))?;
    Ok(out)
}

/// The document's files, anonymised as asked.  `doc_id` names the files.
pub fn anonymize(doc_id: &str, files: &HashMap<String, Vec<u8>>, opts: &Options) -> Result<HashMap<String, Vec<u8>>, String> {
    let content_name = format!("{doc_id}.content");
    let pdf_name = format!("{doc_id}.pdf");
    let content: Value = files.get(&content_name).and_then(|c| serde_json::from_slice(c).ok()).unwrap_or(Value::Null);

    // Which page files and PDF pages stay
    let mut dropped_pages: BTreeSet<String> = BTreeSet::new();
    let mut blank_base: Option<BTreeSet<usize>> = None;
    if !opts.pages.is_empty() {
        let has_base = files.get(&pdf_name).is_some_and(|d| !d.is_empty());
        let mut order = render::page_order(&content, has_base);
        let base_count = files
            .get(&pdf_name)
            .and_then(|d| Document::load_mem(d).ok())
            .map(|d| d.get_pages().len())
            .unwrap_or(0);
        if order.is_empty() {
            order = (0..base_count).map(|i| (None, Some(i))).collect();
        }
        let kept_base: BTreeSet<usize> = order
            .iter()
            .enumerate()
            .filter(|(n, _)| opts.pages.contains(&(n + 1)))
            .filter_map(|(_, (_, b))| *b)
            .collect();
        for (n, (id, _)) in order.iter().enumerate() {
            if let (false, Some(id)) = (opts.pages.contains(&(n + 1)), id) {
                dropped_pages.insert(format!("{doc_id}/{id}.rm"));
            }
        }
        // Pages the document doesn't show go too
        let shown: BTreeSet<String> = order.iter().filter_map(|(id, _)| id.clone()).collect();
        for name in files.keys() {
            if let Some(page) = name.strip_prefix(&format!("{doc_id}/")).and_then(|n| n.strip_suffix(".rm")) {
                if !shown.contains(page) {
                    dropped_pages.insert(name.clone());
                }
            }
        }
        blank_base = Some((0..base_count).filter(|i| !kept_base.contains(i)).collect());
    }

    let mut out = HashMap::new();
    for (name, data) in files {
        if is_dropped(name, opts) || dropped_pages.contains(name) {
            continue;
        }
        let data = if name.ends_with(".metadata") {
            scrub_metadata(data)
        } else if *name == content_name {
            scrub_content(data)
        } else if name.ends_with(".rm") && opts.hide_text {
            let mut d = data.clone();
            hide_text_in_page(&mut d);
            d
        } else if *name == pdf_name && !data.is_empty() && (opts.blank_pdf || blank_base.is_some()) {
            if opts.blank_pdf {
                blank_pdf_pages(data, None)?
            } else {
                blank_pdf_pages(data, blank_base.as_ref())?
            }
        } else {
            data.clone()
        };
        out.insert(name.clone(), data);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;

    #[test]
    fn reads_page_lists() {
        assert_eq!(parse_pages("3, 5-7").unwrap(), BTreeSet::from([3, 5, 6, 7]));
        assert_eq!(parse_pages("  ").unwrap(), BTreeSet::new());
        assert_eq!(parse_pages("2–3").unwrap(), BTreeSet::from([2, 3]));
        assert!(parse_pages("0").is_err());
        assert!(parse_pages("7-5").is_err());
        assert!(parse_pages("first").is_err());
    }

    #[test]
    fn placeholders_keep_byte_lengths() {
        for c in ['a', 'Z', '7', 'ü', 'ß', '€', '漢', '😀', ' ', '.', '\n'] {
            assert_eq!(placeholder(c).len_utf8(), c.len_utf8(), "{c}");
        }
        assert_eq!(placeholder(' '), ' ');
        assert_eq!(placeholder('q'), 'x');
    }

    #[test]
    fn scrubs_names_and_drops_pictures_of_pages() {
        let mut files = HashMap::new();
        files.insert(
            "d.metadata".to_string(),
            br#"{"visibleName": "Tax 2026", "parent": "f1", "type": "DocumentType", "lastModified": "17000", "tags": [{"name": "private"}]}"#.to_vec(),
        );
        files.insert(
            "d.content".to_string(),
            br#"{"fileType": "notebook", "tags": [{"name": "x"}], "documentMetadata": {"title": "Secret", "authors": ["Me"]}, "pages": ["p1"]}"#.to_vec(),
        );
        files.insert("d.thumbnails/p1.png".to_string(), b"png".to_vec());
        files.insert("d.textconversion/p1.json".to_string(), b"{}".to_vec());
        files.insert("d/p1.rm".to_string(), b"lines".to_vec());
        let out = anonymize("d", &files, &Options::default()).unwrap();
        let meta = String::from_utf8(out["d.metadata"].clone()).unwrap();
        assert!(!meta.contains("Tax") && !meta.contains("f1") && !meta.contains("private") && !meta.contains("17000"));
        assert!(meta.contains("DocumentType"));
        let content = String::from_utf8(out["d.content"].clone()).unwrap();
        assert!(!content.contains("Secret") && !content.contains("Me\""));
        assert!(content.contains("notebook"));
        assert!(!out.contains_key("d.thumbnails/p1.png") && !out.contains_key("d.textconversion/p1.json"));
        assert_eq!(out["d/p1.rm"], b"lines");
    }

    #[test]
    fn keeps_only_chosen_pages() {
        let mut files = HashMap::new();
        files.insert("d.content".to_string(), br#"{"pages": ["a", "b", "c"]}"#.to_vec());
        for p in ["a", "b", "c", "orphan"] {
            files.insert(format!("d/{p}.rm"), b"x".to_vec());
        }
        let opts = Options { pages: BTreeSet::from([2]), ..Default::default() };
        let out = anonymize("d", &files, &opts).unwrap();
        assert!(out.contains_key("d/b.rm"));
        assert!(!out.contains_key("d/a.rm") && !out.contains_key("d/c.rm") && !out.contains_key("d/orphan.rm"));
    }

    #[test]
    fn hides_typed_and_highlighted_text() {
        // Typed "Mein Tagebuch\nZeile zwei 😀\n", a highlight over
        // "Geheimes Zitat über €5", and a line (made with tests/v6pages.py)
        let original = include_bytes!("../tests/data/text-page.rm");
        let mut data = original.to_vec();
        hide_text_in_page(&mut data);
        let text = String::from_utf8_lossy(&data);
        for secret in ["Tagebuch", "Zeile", "Geheimes", "Zitat", "über", "€5", "Layer"] {
            assert!(!text.contains(secret), "{secret} still there");
        }
        assert!(text.contains("Xxxx Xxxxxxxx\nXxxxx xxxx 𝑥"));
        assert_eq!(data.len(), original.len());
        // Still the same drawing, with the same layout
        let (a, b) = (render::lines::read_page(original).unwrap(), render::lines::read_page(&data).unwrap());
        assert_eq!(a.strokes.len(), 1);
        assert_eq!(format!("{:?}", a.strokes), format!("{:?}", b.strokes));
        assert_eq!(format!("{:?}", a.highlights), format!("{:?}", b.highlights));
        assert_eq!(a.text.len(), b.text.len());
    }

    fn sample_pdf(pages: usize) -> Vec<u8> {
        use lopdf::content::{Content, Operation};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font = doc.add_object(dictionary! {"Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier"});
        let mut kids = Vec::new();
        for i in 0..pages {
            let content = Content {
                operations: vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 12.into()]),
                    Operation::new("Tj", vec![Object::string_literal(format!("Secret page {i}"))]),
                    Operation::new("ET", vec![]),
                ],
            };
            let c = doc.add_object(Stream::new(Dictionary::new(), content.encode().unwrap()));
            let page = doc.add_object(dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Contents" => c,
                "Resources" => dictionary! {"Font" => dictionary! {"F1" => font}},
                "Rotate" => 90,
            });
            kids.push(page.into());
        }
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => kids, "Count" => pages as i64,
                "MediaBox" => vec![0.into(), 0.into(), 300.into(), 400.into()],
            }),
        );
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages_id});
        doc.trailer.set("Root", catalog);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn blanks_pdf_pages_but_keeps_their_shape() {
        let pdf = sample_pdf(3);
        let out = blank_pdf_pages(&pdf, Some(&BTreeSet::from([0, 2]))).unwrap();
        let doc = Document::load_mem(&out).unwrap();
        let pages: Vec<_> = doc.get_pages().into_values().collect();
        assert_eq!(pages.len(), 3);
        let text = |i: usize| String::from_utf8_lossy(&doc.get_page_content(pages[i]).unwrap()).into_owned();
        assert!(!text(0).contains("Secret"));
        assert!(text(1).contains("Secret page 1"));
        assert!(!text(2).contains("Secret"));
        let p0 = doc.get_dictionary(pages[0]).unwrap();
        assert_eq!(p0.get(b"Rotate").unwrap().as_i64().unwrap(), 90);
        assert!(p0.get(b"MediaBox").is_ok());

        let all = blank_pdf_pages(&pdf, None).unwrap();
        assert!(!String::from_utf8_lossy(&all).contains("Secret"));
        assert!(!String::from_utf8_lossy(&all).contains("Courier"), "unused font removed");
    }
}

//! Making a document's files safer to share in a public bug report, while
//! keeping everything the renderer needs to show the same problem: no
//! name, folder, dates, tags, page thumbnails, handwriting recognition,
//! hidden PDF and EPUB details (author, title, the program and file it was
//! made from, XMP, attachments, earlier versions) or the ids that say whose
//! tablet wrote the handwriting.  Handwriting, typed text and the pages of
//! the PDF stay: they are what gets drawn.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

/// Files that only say what's on the pages, and aren't needed to draw them
fn is_dropped(name: &str) -> bool {
    let folder = name.split('/').next().unwrap_or("");
    folder.ends_with(".thumbnails") || folder.ends_with(".textconversion") || folder.ends_with(".highlights")
}

/// A made-up id in place of the n-th real one
fn placeholder_uuid(n: usize) -> String {
    format!("00000000-0000-4000-8000-{:012x}", n + 1)
}

// .metadata and .content -------------------------------------------------------

/// Keys of a .metadata file that are kept (with harmless values); anything
/// else, such as where a document came from, is left out.
const METADATA_KEYS: &[&str] = &["type", "deleted", "pinned", "synced", "modified", "metadatamodified", "version"];

fn scrub_metadata(data: &[u8]) -> Vec<u8> {
    let Ok(Value::Object(m)) = serde_json::from_slice::<Value>(data) else { return data.to_vec() };
    let mut out = Map::new();
    for key in METADATA_KEYS {
        if let Some(v) = m.get(*key) {
            out.insert(key.to_string(), v.clone());
        }
    }
    out.insert("visibleName".into(), json!("Document"));
    out.insert("parent".into(), json!(""));
    for key in ["lastModified", "createdTime", "lastOpened"] {
        if m.contains_key(key) {
            out.insert(key.into(), json!("0"));
        }
    }
    out.insert("pinned".into(), json!(false));
    serde_json::to_vec_pretty(&Value::Object(out)).unwrap_or_default()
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
    if let Some(Value::Object(pages)) = c.get_mut("cPages") {
        pages.remove("lastOpened");
        // The tablets (authors) that wrote the page list
        if let Some(Value::Array(uuids)) = pages.get_mut("uuids") {
            for (n, u) in uuids.iter_mut().enumerate() {
                if let Some(first) = u.get_mut("first") {
                    *first = json!(placeholder_uuid(n));
                }
            }
        }
    }
    serde_json::to_vec_pretty(&Value::Object(c)).unwrap_or_default()
}

// Handwriting (.rm) ------------------------------------------------------------

const RM_V6_HEADER: &[u8] = b"reMarkable .lines file, version=6";
const RM_HEADER_LEN: usize = 43;
const AUTHOR_IDS_BLOCK: u8 = 0x09;

fn varuint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0;
    loop {
        let b = *data.get(*pos)?;
        *pos += 1;
        if shift < 64 {
            result |= ((b & 0x7F) as u64) << shift;
        }
        shift += 7;
        if b & 0x80 == 0 {
            return Some(result);
        }
    }
}

/// Replace the ids of the tablets that wrote a page (its "author ids"
/// block) with made-up ones of the same length, so nothing else moves.
fn scrub_rm(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    if !data.starts_with(RM_V6_HEADER) || data.len() < RM_HEADER_LEN {
        return out;
    }
    let mut pos = RM_HEADER_LEN;
    let mut n = 0;
    while pos + 8 <= data.len() {
        let len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let block_type = data[pos + 7];
        let start = pos + 8;
        let end = start.saturating_add(len).min(data.len());
        pos = start.saturating_add(len);
        if block_type != AUTHOR_IDS_BLOCK {
            continue;
        }
        let block = &data[..end];
        let mut p = start;
        let Some(count) = varuint(block, &mut p) else { continue };
        for _ in 0..count {
            // A sub-block: tag (index 0, length-prefixed), length, then the
            // id's length, the id and the author number
            if varuint(block, &mut p) != Some(0x0C) {
                break;
            }
            let Some(sub_len) = block.get(p..p + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize) else {
                break;
            };
            p += 4;
            let sub_end = p.saturating_add(sub_len).min(end);
            let mut q = p;
            if let Some(id_len) = varuint(block, &mut q) {
                let id_len = id_len as usize;
                if q + id_len <= sub_end {
                    let fake = uuid::Uuid::parse_str(&placeholder_uuid(n)).expect("valid uuid");
                    let fake = fake.as_bytes();
                    for (i, byte) in out[q..q + id_len].iter_mut().enumerate() {
                        *byte = *fake.get(i).unwrap_or(&0);
                    }
                    n += 1;
                }
            }
            p = sub_end;
        }
    }
    out
}

// PDF --------------------------------------------------------------------------

/// Keys of the document information that say who made it, and how
const INFO_KEYS: &[&[u8]] =
    &[b"/Title", b"/Author", b"/Subject", b"/Keywords", b"/Creator", b"/Producer", b"/CreationDate", b"/ModDate"];

/// The PDF without its hidden details: the document information (author,
/// title, the program and often the file it was made from, dates), XMP
/// metadata, private data of the program that made it, attached files and
/// earlier versions of the file.  The pages, their fonts and images stay.
fn scrub_pdf(data: &[u8]) -> Vec<u8> {
    match scrub_pdf_structure(data) {
        Some(out) => out,
        None => scrub_pdf_bytes(data),
    }
}

/// Rewrite the PDF without its hidden details (with the same reader the
/// renderer uses, so it draws the same).  None if it can't be read.
fn scrub_pdf_structure(data: &[u8]) -> Option<Vec<u8>> {
    use lopdf::{Object, StringFormat};
    let mut doc = lopdf::Document::load_mem(data).ok()?;
    if doc.is_encrypted() {
        return None;
    }
    doc.trailer.remove(b"Info");
    // The file's own id, the same in every copy of it
    if doc.trailer.has(b"ID") {
        let zero = Object::String(vec![0u8; 16], StringFormat::Hexadecimal);
        doc.trailer.set("ID", vec![zero.clone(), zero]);
    }
    let catalog = doc.catalog_mut().ok()?;
    for key in [&b"Metadata"[..], b"PieceInfo", b"AF", b"Collection", b"SpiderInfo", b"Threads"] {
        catalog.remove(key);
    }
    let names_ref = match catalog.get_mut(b"Names") {
        Ok(Object::Dictionary(d)) => {
            d.remove(b"EmbeddedFiles");
            None
        }
        Ok(Object::Reference(id)) => Some(*id),
        _ => None,
    };
    if let Some(d) = names_ref.and_then(|id| doc.get_dictionary_mut(id).ok()) {
        d.remove(b"EmbeddedFiles");
    }
    for object in doc.objects.values_mut() {
        // Files attached to the PDF (or to a note on a page) are emptied, so
        // the note itself still shows
        if let Object::Stream(s) = object {
            if s.dict.has_type(b"EmbeddedFile") {
                s.dict.remove(b"Params");
                s.dict.remove(b"Filter");
                s.dict.remove(b"DecodeParms");
                s.set_content(Vec::new());
            }
        }
        let dict = match object {
            Object::Dictionary(d) => d,
            Object::Stream(s) => &mut s.dict,
            _ => continue,
        };
        // On pages, images and other parts: their own XMP and private data
        dict.remove(b"Metadata");
        dict.remove(b"PieceInfo");
        dict.remove(b"LastModified");
        if dict.has(b"EF") || dict.has_type(b"Filespec") {
            for key in [&b"F"[..], b"UF"] {
                if dict.has(key) {
                    dict.set(key, Object::string_literal("attachment"));
                }
            }
            dict.remove(b"Desc");
        }
    }
    doc.prune_objects();
    let mut out = Vec::new();
    doc.save_to(&mut out).ok()?;
    Some(out)
}

/// For a PDF that can't be read: blank out the document information and
/// XMP where they can be found, keeping every byte in its place.
fn scrub_pdf_bytes(data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    for key in INFO_KEYS {
        let mut from = 0;
        while let Some(i) = find(&out[from..], key).map(|i| i + from) {
            from = i + key.len();
            let mut p = from;
            while p < out.len() && out[p].is_ascii_whitespace() {
                p += 1;
            }
            match out.get(p) {
                Some(b'(') => {
                    // A literal string, which may hold (balanced) brackets and escapes
                    let mut depth = 0;
                    let mut q = p;
                    while q < out.len() {
                        match out[q] {
                            b'\\' => {
                                out[q] = b' ';
                                if q + 1 < out.len() {
                                    out[q + 1] = b' ';
                                }
                                q += 2;
                                continue;
                            }
                            b'(' => depth += 1,
                            b')' => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        if q > p {
                            out[q] = b' ';
                        }
                        q += 1;
                    }
                    // Brackets inside were blanked too, so it still closes
                }
                Some(b'<') if out.get(p + 1) != Some(&b'<') => {
                    let mut q = p + 1;
                    while q < out.len() && out[q] != b'>' {
                        if out[q].is_ascii_hexdigit() {
                            out[q] = b'0';
                        }
                        q += 1;
                    }
                }
                _ => {}
            }
        }
    }
    let mut from = 0;
    while let Some(start) = find(&out[from..], b"<x:xmpmeta").map(|i| i + from) {
        let Some(end) = find(&out[start..], b"</x:xmpmeta>").map(|i| i + start + b"</x:xmpmeta>".len()) else {
            break;
        };
        out[start..end].fill(b' ');
        from = end;
    }
    out
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

// EPUB -------------------------------------------------------------------------

/// Files in an EPUB that only say who bought or read it
fn epub_extra(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with("itunesmetadata") || lower == "itunesartwork" || lower.ends_with("calibre_bookmarks.txt")
}

/// The text between the first `<tag ...>` and `</tag>`, as byte positions
/// of the content.
fn element(text: &str, tag: &str, from: usize) -> Option<(usize, usize, usize, usize)> {
    let open = format!("<{tag}");
    let mut search = from;
    let start = loop {
        let i = text[search..].find(&open)? + search;
        let next = text[i + open.len()..].chars().next()?;
        if next == '>' || next.is_whitespace() || next == '/' {
            break i;
        }
        search = i + open.len();
    };
    let content_start = text[start..].find('>')? + start + 1;
    if text[..content_start].ends_with("/>") {
        return Some((start, content_start, content_start, content_start));
    }
    let close = format!("</{tag}>");
    let content_end = text[content_start..].find(&close)? + content_start;
    Some((start, content_start, content_end, content_end + close.len()))
}

/// The package file without its title, authors, publisher, ids, dates,
/// description and the like: only what an EPUB needs.
fn scrub_opf(text: &str) -> String {
    let Some((start, inner_start, inner_end, end)) = element(text, "metadata", 0)
        .or_else(|| element(text, "opf:metadata", 0))
    else {
        return text.to_string();
    };
    let inner = &text[inner_start..inner_end];
    let language = element(inner, "dc:language", 0).map(|(_, a, b, _)| inner[a..b].trim().to_string());
    let unique = element(text, "package", 0)
        .and_then(|(s, cs, _, _)| attribute(&text[s..cs], "unique-identifier"))
        .unwrap_or_else(|| "id".into());
    let cover = find_meta_cover(inner);
    let dc = "xmlns:dc=\"http://purl.org/dc/elements/1.1/\"";
    let mut new = String::new();
    new.push_str(&format!("\n    <dc:title {dc}>Document</dc:title>"));
    new.push_str(&format!("\n    <dc:identifier {dc} id=\"{unique}\">urn:uuid:{}</dc:identifier>", placeholder_uuid(0)));
    new.push_str(&format!("\n    <dc:language {dc}>{}</dc:language>", language.as_deref().unwrap_or("en")));
    if text.contains("version=\"3") {
        new.push_str("\n    <meta property=\"dcterms:modified\">2000-01-01T00:00:00Z</meta>");
    }
    if let Some(cover) = cover {
        new.push_str(&format!("\n    {cover}"));
    }
    new.push_str("\n  ");
    let open_tag = &text[start..inner_start];
    let close_tag = &text[inner_end..end];
    format!("{}{open_tag}{new}{close_tag}{}", &text[..start], &text[end..])
}

/// `<meta name="cover" content="..."/>`, which says which image is the cover
fn find_meta_cover(inner: &str) -> Option<String> {
    let mut from = 0;
    while let Some((s, cs, _, e)) = element(inner, "meta", from) {
        let tag = &inner[s..cs];
        if attribute(tag, "name").as_deref() == Some("cover") {
            let content = attribute(tag, "content")?;
            return Some(format!("<meta name=\"cover\" content=\"{content}\"/>"));
        }
        from = e.max(cs);
    }
    None
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let key = format!(" {name}={quote}");
        if let Some(i) = tag.find(&key) {
            let rest = &tag[i + key.len()..];
            return rest.find(quote).map(|j| rest[..j].to_string());
        }
    }
    None
}

/// The table of contents' title, author and book id
fn scrub_ncx(text: &str) -> String {
    let mut text = text.to_string();
    for tag in ["docTitle", "docAuthor"] {
        let mut from = 0;
        while let Some((_, a, b, e)) = element(&text, tag, from) {
            let replacement = "<text>Document</text>";
            text.replace_range(a..b, replacement);
            from = e - (b - a) + replacement.len();
        }
    }
    let mut from = 0;
    while let Some((s, cs, _, e)) = element(&text, "meta", from) {
        let tag = text[s..cs].to_string();
        if attribute(&tag, "name").as_deref() == Some("dtb:uid") {
            if let Some(content) = attribute(&tag, "content") {
                let new_tag = tag.replace(&content, &placeholder_uuid(0));
                text.replace_range(s..cs, &new_tag);
            }
        }
        from = e.max(cs);
    }
    text
}

/// The EPUB without who wrote, published or bought it.  Kept as it is if it
/// can't be read.
fn scrub_epub(data: &[u8]) -> Vec<u8> {
    let Ok(files) = crate::cloud::zipfile::read_all(data) else { return data.to_vec() };
    let mut out: Vec<(String, Vec<u8>)> = files
        .into_iter()
        .filter(|(name, _)| !epub_extra(name))
        .map(|(name, data)| {
            let lower = name.to_lowercase();
            let data = if lower.ends_with(".opf") {
                scrub_opf(&String::from_utf8_lossy(&data)).into_bytes()
            } else if lower.ends_with(".ncx") {
                scrub_ncx(&String::from_utf8_lossy(&data)).into_bytes()
            } else {
                data
            };
            (name, data)
        })
        .collect();
    // An EPUB starts with its "mimetype" file
    out.sort_by_key(|(name, _)| name.as_str() != "mimetype");
    crate::cloud::zipfile::write_stored(&out, 0.0)
}

// -------------------------------------------------------------------------------

/// The document's files without what identifies it.  `doc_id` names the
/// files.
pub fn anonymize(doc_id: &str, files: &HashMap<String, Vec<u8>>) -> HashMap<String, Vec<u8>> {
    let content_name = format!("{doc_id}.content");
    files
        .iter()
        .filter(|(name, _)| !is_dropped(name))
        .map(|(name, data)| {
            let data = if name.ends_with(".metadata") {
                scrub_metadata(data)
            } else if *name == content_name {
                scrub_content(data)
            } else if name.ends_with(".rm") {
                scrub_rm(data)
            } else if name.ends_with(".pdf") {
                scrub_pdf(data)
            } else if name.ends_with(".epub") {
                scrub_epub(data)
            } else {
                data.clone()
            };
            (name.clone(), data)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_names_and_drops_pictures_of_pages() {
        let mut files = HashMap::new();
        files.insert(
            "d.metadata".to_string(),
            br#"{"visibleName": "Tax 2026", "parent": "f1", "type": "DocumentType", "lastModified": "17000", "source": "me@example.com", "tags": [{"name": "private"}]}"#.to_vec(),
        );
        files.insert(
            "d.content".to_string(),
            br#"{"fileType": "notebook", "tags": [{"name": "x"}], "documentMetadata": {"title": "Secret", "authors": ["Me"]}, "pages": ["p1"],
                 "cPages": {"lastOpened": {"timestamp": "1:1", "value": "p1"}, "pages": [], "uuids": [{"first": "495ba59f-c943-2b5c-b455-3682f6948906", "second": 1}]}}"#.to_vec(),
        );
        files.insert("d.thumbnails/p1.png".to_string(), b"png".to_vec());
        files.insert("d.textconversion/p1.json".to_string(), b"{}".to_vec());
        files.insert("d/p1.rm".to_string(), b"lines".to_vec());
        let out = anonymize("d", &files);
        let meta = String::from_utf8(out["d.metadata"].clone()).unwrap();
        assert!(!meta.contains("Tax") && !meta.contains("f1") && !meta.contains("private") && !meta.contains("17000"));
        assert!(!meta.contains("example.com"));
        assert!(meta.contains("DocumentType"));
        let content = String::from_utf8(out["d.content"].clone()).unwrap();
        assert!(!content.contains("Secret") && !content.contains("Me\""));
        assert!(!content.contains("495ba59f") && !content.contains("lastOpened"));
        assert!(content.contains("notebook"));
        assert!(!out.contains_key("d.thumbnails/p1.png") && !out.contains_key("d.textconversion/p1.json"));
        assert_eq!(out["d/p1.rm"], b"lines");
    }

    fn pdf_with_details() -> Vec<u8> {
        use lopdf::{dictionary, Object, Stream};
        let mut doc = lopdf::Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let content = doc.add_object(Stream::new(dictionary! {}, b"0 0 m 10 10 l S".to_vec()));
        let xmp = doc.add_object(Stream::new(
            dictionary! {"Type" => "Metadata", "Subtype" => "XML"},
            b"<x:xmpmeta><dc:creator>Erika Mustermann</dc:creator></x:xmpmeta>".to_vec(),
        ));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        });
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! {"Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1}));
        let catalog = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages_id, "Metadata" => xmp});
        let info = doc.add_object(dictionary! {
            "Author" => Object::string_literal("Erika Mustermann"),
            "Title" => Object::string_literal("Microsoft Word - Steuer_2026.docx"),
        });
        doc.trailer.set("Root", catalog);
        doc.trailer.set("Info", info);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn removes_hidden_pdf_details_but_keeps_the_pages() {
        let pdf = pdf_with_details();
        assert!(find(&pdf, b"Mustermann").is_some());
        let out = scrub_pdf(&pdf);
        assert!(find(&out, b"Mustermann").is_none());
        assert!(find(&out, b"Steuer").is_none());
        let doc = lopdf::Document::load_mem(&out).unwrap();
        assert_eq!(doc.get_pages().len(), 1);
        assert!(find(&out, b"10 10 l").is_some());
    }

    #[test]
    fn blanks_details_of_unreadable_pdfs_in_place() {
        let pdf = b"%PDF-1.4\n1 0 obj << /Author (Erika (M.) Mu\\)stermann) /Title <4142> >> endobj\n<x:xmpmeta>me</x:xmpmeta> broken".to_vec();
        let out = scrub_pdf_bytes(&pdf);
        assert_eq!(out.len(), pdf.len());
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("Erika") && !text.contains("stermann") && !text.contains("4142") && !text.contains(">me<"));
        assert!(text.contains("/Author (") && text.contains("broken"));
    }

    #[test]
    fn removes_epub_details() {
        let opf = r#"<?xml version="1.0"?><package version="3.0" unique-identifier="bookid"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>My Diary</dc:title><dc:creator>Erika</dc:creator><dc:identifier id="bookid">isbn-123</dc:identifier><dc:language>de</dc:language><meta name="cover" content="img1"/><meta name="calibre:timestamp" content="2026"/></metadata><manifest/></package>"#;
        let ncx = r#"<ncx><head><meta name="dtb:uid" content="isbn-123"/></head><docTitle><text>My Diary</text></docTitle><docAuthor><text>Erika</text></docAuthor></ncx>"#;
        let files = vec![
            ("mimetype".to_string(), b"application/epub+zip".to_vec()),
            ("OEBPS/content.opf".to_string(), opf.as_bytes().to_vec()),
            ("OEBPS/toc.ncx".to_string(), ncx.as_bytes().to_vec()),
            ("iTunesMetadata.plist".to_string(), b"apple-id".to_vec()),
            ("OEBPS/ch1.xhtml".to_string(), b"<p>text</p>".to_vec()),
        ];
        let epub = crate::cloud::zipfile::write_stored(&files, 1.7e9);
        let out = crate::cloud::zipfile::read_all(&scrub_epub(&epub)).unwrap();
        assert_eq!(out[0].0, "mimetype");
        let get = |n: &str| String::from_utf8(out.iter().find(|(name, _)| name == n).unwrap().1.clone()).unwrap();
        let opf = get("OEBPS/content.opf");
        assert!(!opf.contains("Diary") && !opf.contains("Erika") && !opf.contains("isbn") && !opf.contains("calibre"));
        assert!(opf.contains("<dc:language xmlns:dc=\"http://purl.org/dc/elements/1.1/\">de</dc:language>"));
        assert!(opf.contains("id=\"bookid\"") && opf.contains("content=\"img1\"") && opf.contains("<manifest/>"));
        let ncx = get("OEBPS/toc.ncx");
        assert!(!ncx.contains("Diary") && !ncx.contains("Erika") && !ncx.contains("isbn"));
        assert!(out.iter().all(|(n, _)| n != "iTunesMetadata.plist"));
        assert_eq!(get("OEBPS/ch1.xhtml"), "<p>text</p>");
    }

    #[test]
    fn replaces_author_ids_in_handwriting() {
        let mut page = RM_V6_HEADER.to_vec();
        page.resize(RM_HEADER_LEN, b' ');
        let id = [0xAB; 16];
        // Sub-block: id length, id, author number
        let mut sub = vec![16u8];
        sub.extend(id);
        sub.extend(1u16.to_le_bytes());
        let mut body = vec![1u8, 0x0C];
        body.extend((sub.len() as u32).to_le_bytes());
        body.extend(&sub);
        page.extend((body.len() as u32).to_le_bytes());
        page.extend([0, 1, 1, AUTHOR_IDS_BLOCK]);
        page.extend(&body);
        page.extend([0, 0, 0, 0, 0, 1, 1, 0x0A]);
        let out = scrub_rm(&page);
        assert_eq!(out.len(), page.len());
        assert!(find(&out, &id).is_none());
        assert_eq!(&out[out.len() - 8..], &page[page.len() - 8..]);
    }
}

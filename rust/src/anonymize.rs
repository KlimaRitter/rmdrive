//! Making a document's files safer to share in a public bug report, while
//! keeping everything the renderer needs to show the same problem: no
//! name, folder, dates, tags, book title or author, page thumbnails, or
//! handwriting recognition.  Handwriting, typed text and the PDF stay: they
//! are what gets drawn.

use std::collections::HashMap;

use serde_json::{json, Value};

/// Files that only say what's on the pages, and aren't needed to draw them
fn is_dropped(name: &str) -> bool {
    let folder = name.split('/').next().unwrap_or("");
    folder.ends_with(".thumbnails") || folder.ends_with(".textconversion") || folder.ends_with(".highlights")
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
            br#"{"visibleName": "Tax 2026", "parent": "f1", "type": "DocumentType", "lastModified": "17000", "tags": [{"name": "private"}]}"#.to_vec(),
        );
        files.insert(
            "d.content".to_string(),
            br#"{"fileType": "notebook", "tags": [{"name": "x"}], "documentMetadata": {"title": "Secret", "authors": ["Me"]}, "pages": ["p1"]}"#.to_vec(),
        );
        files.insert("d.thumbnails/p1.png".to_string(), b"png".to_vec());
        files.insert("d.textconversion/p1.json".to_string(), b"{}".to_vec());
        files.insert("d/p1.rm".to_string(), b"lines".to_vec());
        let out = anonymize("d", &files);
        let meta = String::from_utf8(out["d.metadata"].clone()).unwrap();
        assert!(!meta.contains("Tax") && !meta.contains("f1") && !meta.contains("private") && !meta.contains("17000"));
        assert!(meta.contains("DocumentType"));
        let content = String::from_utf8(out["d.content"].clone()).unwrap();
        assert!(!content.contains("Secret") && !content.contains("Me\""));
        assert!(content.contains("notebook"));
        assert!(!out.contains_key("d.thumbnails/p1.png") && !out.contains_key("d.textconversion/p1.json"));
        assert_eq!(out["d/p1.rm"], b"lines");
    }
}

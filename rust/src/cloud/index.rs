//! Index files of the reMarkable sync protocol.
//!
//! The cloud stores everything as content-addressed blobs.  The root index
//! lists one entry per document or folder, each pointing to another index
//! listing the files of that item (`.metadata`, `.content`, `.pdf`, one `.rm`
//! file per annotated page, ...).
//!
//! Schema 3:   `3\n<hash>:<type>:<id>:<subfiles>:<size>\n...`
//! Schema 4 adds a summary line after the version: `0:<id>:<count>:<total size>`.

use sha2::{Digest, Sha256};

pub const DOC_ENTRY_TYPE: &str = "80000000";
pub const FILE_ENTRY_TYPE: &str = "0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub hash: String,
    pub kind: String,
    pub id: String,
    pub subfiles: u64,
    pub size: u64,
}

impl Entry {
    pub fn line(&self) -> String {
        format!("{}:{}:{}:{}:{}", self.hash, self.kind, self.id, self.subfiles, self.size)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct IndexFormatError(pub String);

pub fn parse_index(data: &[u8]) -> Result<(u32, Vec<Entry>), IndexFormatError> {
    let text = std::str::from_utf8(data).map_err(|_| IndexFormatError("Index is not UTF-8".into()))?;
    let mut lines = text.lines();
    let first = lines.next().ok_or_else(|| IndexFormatError("Empty index".into()))?;
    let schema: u32 = first
        .trim()
        .parse()
        .map_err(|_| IndexFormatError(format!("Unknown index header {first:?}")))?;
    if schema != 3 && schema != 4 {
        return Err(IndexFormatError(format!("Unsupported index schema {schema}")));
    }
    let mut body: Vec<&str> = lines.collect();
    if schema == 4 && body.first().is_some_and(|l| l.starts_with("0:")) {
        body.remove(0); // Summary line; recomputed when writing
    }
    let mut entries = Vec::new();
    for line in body {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() != 5 {
            return Err(IndexFormatError(format!("Malformed index line {line:?}")));
        }
        let num = |s: &str| {
            s.parse::<u64>()
                .map_err(|_| IndexFormatError(format!("Malformed index line {line:?}")))
        };
        entries.push(Entry {
            hash: parts[0].to_string(),
            kind: parts[1].to_string(),
            id: parts[2].to_string(),
            subfiles: num(parts[3])?,
            size: num(parts[4])?,
        });
    }
    Ok((schema, entries))
}

fn sorted(entries: &[Entry]) -> Vec<&Entry> {
    let mut v: Vec<&Entry> = entries.iter().collect();
    v.sort_by(|a, b| a.id.cmp(&b.id));
    v
}

pub fn format_index(entries: &[Entry], schema: u32, index_id: &str) -> Vec<u8> {
    let entries = sorted(entries);
    let mut out = format!("{schema}\n");
    if schema >= 4 {
        let total: u64 = entries.iter().map(|e| e.size).sum();
        out.push_str(&format!("0:{index_id}:{}:{total}\n", entries.len()));
    }
    for e in entries {
        out.push_str(&e.line());
        out.push('\n');
    }
    out.into_bytes()
}

pub fn blob_hash(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// The hash under which an index is stored: computed from the hashes of the
/// entries, sorted by ID, rather than from the text of the index.
pub fn index_hash(entries: &[Entry]) -> String {
    let mut h = Sha256::new();
    for e in sorted(entries) {
        h.update(hex::decode(&e.hash).unwrap_or_default());
    }
    hex::encode(h.finalize())
}

pub fn file_entry(name: &str, data: &[u8]) -> Entry {
    Entry {
        hash: blob_hash(data),
        kind: FILE_ENTRY_TYPE.into(),
        id: name.into(),
        subfiles: 0,
        size: data.len() as u64,
    }
}

pub fn doc_entry(doc_id: &str, hash: &str, files: &[Entry], schema: u32) -> Entry {
    // Schema 3 clients write 0 for the size of a document entry
    let size = if schema >= 4 { files.iter().map(|f| f.size).sum() } else { 0 };
    Entry {
        hash: hash.into(),
        kind: DOC_ENTRY_TYPE.into(),
        id: doc_id.into(),
        subfiles: files.len() as u64,
        size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_schema_4() {
        let files = vec![file_entry("b.metadata", b"{}"), file_entry("b.content", b"{}")];
        let text = format_index(&files, 4, "b");
        let s = String::from_utf8(text.clone()).unwrap();
        assert!(s.starts_with("4\n0:b:2:4\n"));
        let (schema, parsed) = parse_index(&text).unwrap();
        assert_eq!(schema, 4);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "b.content");
    }

    #[test]
    fn index_hash_uses_entry_hashes() {
        let a = file_entry("a", b"1");
        let b = file_entry("b", b"2");
        let mut h = Sha256::new();
        h.update(hex::decode(&a.hash).unwrap());
        h.update(hex::decode(&b.hash).unwrap());
        assert_eq!(index_hash(&[b.clone(), a.clone()]), hex::encode(h.finalize()));
    }
}

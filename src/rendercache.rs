//! Prepared documents (rendered PDFs, downloads, raw zips) kept on disk.
//!
//! Each file is named after a key built from the document's hash (which
//! changes whenever the document changes), the mode and the rendering
//! settings, so a stale copy can never be returned.  The least recently used
//! files are removed to keep the folder under its size limit.

use std::io::Write;
use std::path::PathBuf;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::paths;

/// Raise this whenever rendering changes, so PDFs rendered by an older
/// version are made again instead of being served from the cache.
/// 1: typed text is wrapped (PR #55); before, the key had no number.
/// 2: typed text sized and spaced like the tablet's own PDF export.
const RENDERER: u32 = 2;

pub fn make_key(doc_hash: Option<&str>, mode: &str, settings: &Value) -> Option<String> {
    let hash = doc_hash.filter(|h| !h.is_empty())?;
    let text = serde_json::to_string(&serde_json::json!([hash, mode, settings, RENDERER])).ok()?;
    Some(hex::encode(Sha256::digest(text.as_bytes())))
}

fn path(key: &str) -> PathBuf {
    paths::render_cache_dir().join(format!("{key}.bin"))
}

pub fn get(key: Option<&str>) -> Option<Vec<u8>> {
    let p = path(key?);
    let data = std::fs::read(&p).ok()?;
    // Mark as recently used
    if let Ok(f) = std::fs::File::options().append(true).open(&p) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
    Some(data)
}

/// Store `data` under `key`, then trim the cache to `max_bytes`.
pub fn put(key: Option<&str>, data: &[u8], max_bytes: u64) {
    let Some(key) = key else { return };
    if max_bytes == 0 || data.len() as u64 > max_bytes {
        return;
    }
    let folder = paths::render_cache_dir();
    let result = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(&folder)?;
        let tmp = folder.join(format!(".{}.{}.tmp", key, std::process::id()));
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        drop(f);
        std::fs::rename(&tmp, path(key))
    })();
    if let Err(e) = result {
        log::warn!("Could not save to the document cache: {e}");
        return;
    }
    prune(max_bytes);
}

/// Delete the least recently used files until the cache fits.
pub fn prune(max_bytes: u64) {
    let Ok(dir) = std::fs::read_dir(paths::render_cache_dir()) else { return };
    let mut entries: Vec<(std::time::SystemTime, u64, PathBuf)> = dir
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "bin"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), e.path()))
        })
        .collect();
    entries.sort();
    let mut total: u64 = entries.iter().map(|e| e.1).sum();
    for (_, size, p) in entries {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(p).is_ok() {
            total -= size;
        }
    }
}

/// Delete the whole cache.  Returns the folder if it existed.
pub fn clear() -> Option<PathBuf> {
    let folder = paths::render_cache_dir();
    if folder.exists() {
        let _ = std::fs::remove_dir_all(&folder);
        return Some(folder);
    }
    None
}

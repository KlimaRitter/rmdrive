//! On-disk cache of small blobs, shared with the Python version (same
//! SQLite file and tables).  Blobs are addressed by their hash, so a cached
//! blob never goes stale.

use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};

use crate::paths;

static CONN: Mutex<Option<Connection>> = Mutex::new(None);

fn with_conn<T>(f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Option<T> {
    let mut guard = CONN.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let path = paths::blob_cache_file();
        let conn = if path.as_os_str() == ":memory:" {
            Connection::open_in_memory()
        } else {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            Connection::open(&path)
        };
        let conn = match conn {
            Ok(c) => c,
            Err(e) => {
                log::warn!("Cannot open the cache: {e}");
                return None;
            }
        };
        let setup = conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS blobs (hash TEXT PRIMARY KEY, data BLOB);
             CREATE TABLE IF NOT EXISTS properties
                (key TEXT, property TEXT, value BLOB, UNIQUE(key, property));",
        );
        if let Err(e) = setup {
            log::warn!("Cannot set up the cache: {e}");
            return None;
        }
        let _ = conn.busy_timeout(std::time::Duration::from_secs(5));
        *guard = Some(conn);
    }
    match f(guard.as_ref().unwrap()) {
        Ok(v) => Some(v),
        Err(e) => {
            log::warn!("Cache access failed: {e}");
            None
        }
    }
}

pub fn get_blob(hash: &str) -> Option<Vec<u8>> {
    with_conn(|c| {
        c.query_row("SELECT data FROM blobs WHERE hash=?", [hash], |r| r.get::<_, Vec<u8>>(0))
            .optional()
    })
    .flatten()
}

pub fn set_blob(hash: &str, data: &[u8]) {
    with_conn(|c| c.execute("INSERT OR REPLACE INTO blobs VALUES (?, ?)", params![hash, data]));
}

/// A numeric property (Python stores ints, which SQLite keeps as INTEGER).
pub fn get_property_int(key: &str, property: &str) -> Option<i64> {
    with_conn(|c| {
        c.query_row(
            "SELECT value FROM properties WHERE key=? AND property=?",
            params![key, property],
            |r| r.get::<_, i64>(0),
        )
        .optional()
    })
    .flatten()
}

pub fn set_property_int(key: &str, property: &str, value: i64) {
    with_conn(|c| {
        c.execute(
            "INSERT OR REPLACE INTO properties VALUES (?, ?, ?)",
            params![key, property, value],
        )
    });
}

/// Delete the cache, which holds document names and other metadata.
pub fn clear() -> Option<std::path::PathBuf> {
    *CONN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let path = paths::blob_cache_file();
    if path.as_os_str() != ":memory:" && path.exists() {
        let _ = std::fs::remove_file(&path);
        return Some(path);
    }
    None
}

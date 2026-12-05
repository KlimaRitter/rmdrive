//! Storage for authentication tokens (~/.config/rmdrive/auth.json), in the
//! same format as the Python version.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use serde_json::{Map, Value};

use crate::paths;

#[derive(Debug)]
pub struct AuthConfig {
    pub path: PathBuf,
    data: Map<String, Value>,
    /// Kept in memory only (for tests)
    ephemeral: bool,
}

impl AuthConfig {
    pub fn load(path: Option<PathBuf>) -> AuthConfig {
        let path = path.unwrap_or_else(paths::auth_file);
        let mut data = Map::new();
        if path.exists() {
            match std::fs::read_to_string(&path).map(|t| serde_json::from_str::<Value>(&t)) {
                Ok(Ok(Value::Object(m))) => data = m,
                Ok(Ok(_)) | Ok(Err(_)) => log::warn!("Could not read {}: not a JSON object", path.display()),
                Err(e) => log::warn!("Could not read {}: {e}", path.display()),
            }
        }
        AuthConfig { path, data, ephemeral: false }
    }

    #[allow(dead_code)]
    pub fn in_memory() -> AuthConfig {
        AuthConfig { path: PathBuf::new(), data: Map::new(), ephemeral: true }
    }

    pub fn get_str(&self, key: &str) -> Option<String> {
        match self.data.get(key) {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        }
    }

    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.data.get(key).and_then(Value::as_f64)
    }

    pub fn set(&mut self, key: &str, value: Value) {
        self.data.insert(key.into(), value);
        self.save();
    }

    pub fn update(&mut self, values: Vec<(&str, Value)>) {
        for (k, v) in values {
            self.data.insert(k.into(), v);
        }
        self.save();
    }

    pub fn remove(&mut self, key: &str) {
        self.data.remove(key);
        self.save();
    }

    fn save(&self) {
        if self.ephemeral {
            return;
        }
        let result = (|| -> std::io::Result<()> {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            // Tokens grant access to the account; keep them private.
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&self.path)?;
            let text = serde_json::to_string_pretty(&Value::Object(self.data.clone()))?;
            f.write_all(text.as_bytes())
        })();
        if let Err(e) = result {
            log::error!("Could not save {}: {e}", self.path.display());
        }
    }
}

/// Delete the saved login.
/// Returns the files changed.
pub fn forget_login() -> Vec<PathBuf> {
    let mut changed = Vec::new();
    let path = paths::auth_file();
    if path.exists() && std::fs::remove_file(&path).is_ok() {
        changed.push(path);
    }
    changed
}

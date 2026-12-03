//! Base directories (XDG Base Directory spec) and the files rM Drive keeps.

use std::path::{Path, PathBuf};

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn base(variable: &str, default: &str) -> PathBuf {
    match std::env::var_os(variable) {
        // The spec says relative paths are invalid and should be ignored
        Some(v) if Path::new(&v).is_absolute() => PathBuf::from(v),
        _ => home().join(default),
    }
}

pub fn config_home() -> PathBuf {
    base("XDG_CONFIG_HOME", ".config")
}

pub fn cache_home() -> PathBuf {
    base("XDG_CACHE_HOME", ".cache")
}

pub fn data_home() -> PathBuf {
    base("XDG_DATA_HOME", ".local/share")
}

/// `~/...` to an absolute path.
pub fn expand_user(path: &str) -> PathBuf {
    if path == "~" {
        return home();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return home().join(rest);
    }
    PathBuf::from(path)
}

pub fn config_file() -> PathBuf {
    config_home().join("rmdrive").join("config.ini")
}

pub fn auth_file() -> PathBuf {
    match std::env::var_os("RMDRIVE_AUTH_FILE") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => config_home().join("rmdrive").join("auth.json"),
    }
}

/// Where rmcl, which the original RMfuse used, kept its tokens
pub fn legacy_auth_file() -> PathBuf {
    config_home().join("rmcl").join("config.json")
}

pub fn blob_cache_file() -> PathBuf {
    match std::env::var_os("RMDRIVE_CACHE_FILE") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => cache_home().join("rmdrive").join("cache.db"),
    }
}

pub fn render_cache_dir() -> PathBuf {
    match std::env::var_os("RMDRIVE_RENDER_CACHE") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => cache_home().join("rmdrive").join("rendered"),
    }
}

/// Whether `path` is the root of a mount.
pub fn is_mount(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let Ok(parent) = std::fs::symlink_metadata(path.join("..")) else {
        return false;
    };
    meta.dev() != parent.dev() || meta.ino() == parent.ino()
}

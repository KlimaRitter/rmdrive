//! Settings in ~/.config/rmdrive/config.ini, in the format Python's
//! ConfigParser reads and writes, so the Python and Rust versions share it.

use std::fmt;
use std::path::Path;

use crate::paths;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Meta,
    Raw,
    Orig,
    Annot,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "meta" => Some(Mode::Meta),
            "raw" => Some(Mode::Raw),
            "orig" => Some(Mode::Orig),
            "annot" => Some(Mode::Annot),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::Meta => "meta",
            Mode::Raw => "raw",
            Mode::Orig => "orig",
            Mode::Annot => "annot",
        }
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A minimal INI file, keeping the order of sections and keys.
#[derive(Default, Clone, Debug)]
pub struct Ini {
    pub sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn parse(text: &str) -> Ini {
        let mut ini = Ini::default();
        let mut current: Option<usize> = None;
        let mut last_key: Option<(usize, usize)> = None;
        for raw in text.lines() {
            let line = raw.trim_end();
            let trimmed = line.trim_start();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                continue;
            }
            // Continuation lines (indented) belong to the previous value
            if line.starts_with([' ', '\t']) {
                if let Some((s, k)) = last_key {
                    let v = &mut ini.sections[s].1[k].1;
                    v.push('\n');
                    v.push_str(trimmed);
                    continue;
                }
            }
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                let name = trimmed[1..trimmed.len() - 1].trim().to_string();
                current = Some(ini.section_index(&name));
                last_key = None;
                continue;
            }
            let Some(s) = current else { continue };
            let pos = trimmed.find(['=', ':']);
            let (key, value) = match pos {
                Some(p) => (trimmed[..p].trim(), trimmed[p + 1..].trim()),
                None => (trimmed, ""),
            };
            let key = key.to_lowercase();
            let entries = &mut ini.sections[s].1;
            if let Some(k) = entries.iter().position(|(n, _)| *n == key) {
                entries[k].1 = value.to_string();
                last_key = Some((s, k));
            } else {
                entries.push((key, value.to_string()));
                last_key = Some((s, entries.len() - 1));
            }
        }
        ini
    }

    fn section_index(&mut self, name: &str) -> usize {
        if let Some(i) = self.sections.iter().position(|(n, _)| n == name) {
            return i;
        }
        self.sections.push((name.to_string(), Vec::new()));
        self.sections.len() - 1
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        let key = key.to_lowercase();
        self.sections
            .iter()
            .find(|(n, _)| n == section)
            .and_then(|(_, e)| e.iter().find(|(k, _)| *k == key))
            .map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let s = self.section_index(section);
        let key = key.to_lowercase();
        let entries = &mut self.sections[s].1;
        if let Some(e) = entries.iter_mut().find(|(k, _)| *k == key) {
            e.1 = value.to_string();
        } else {
            entries.push((key, value.to_string()));
        }
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (name, entries) in &self.sections {
            out.push_str(&format!("[{name}]\n"));
            for (k, v) in entries {
                let v = v.replace('\n', "\n\t");
                if v.is_empty() {
                    out.push_str(&format!("{k} = \n"));
                } else {
                    out.push_str(&format!("{k} = {v}\n"));
                }
            }
            out.push('\n');
        }
        out
    }
}

/// The settings and their defaults, in the order they are written.
pub const DEFAULTS: &[(&str, &[(&str, &str)])] = &[
    ("mount", &[("mountpoint", ""), ("mode", "annot"), ("refresh_seconds", "60")]),
    ("render", &[("template_alpha", "0.3")]),
    ("cache", &[("documents_mb", "1024")]),
    ("backup", &[("folder", "~/reMarkable-backup"), ("auto", "False")]),
    ("welcome", &[("shown", "False")]),
    ("updates", &[("check", "True")]),
    ("tray", &[("show", "True")]),
];

fn default_of(section: &str, key: &str) -> &'static str {
    DEFAULTS
        .iter()
        .find(|(s, _)| *s == section)
        .and_then(|(_, e)| e.iter().find(|(k, _)| *k == key))
        .map(|(_, v)| *v)
        .unwrap_or("")
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// The settings, as read from the config file.
#[derive(Clone, Debug)]
pub struct Settings {
    pub mountpoint: String,
    pub mode: Mode,
    pub refresh_seconds: i64,
    pub template_alpha: f64,
    pub documents_mb: i64,
    pub backup_folder: String,
    pub backup_auto: bool,
    pub welcome_shown: bool,
    pub updates_check: bool,
    pub tray_show: bool,
}

fn read_file(path: &Path) -> Ini {
    std::fs::read_to_string(path)
        .map(|t| Ini::parse(&t))
        .unwrap_or_default()
}

pub fn load() -> Settings {
    let ini = read_file(&paths::config_file());
    let raw = |s: &str, k: &str| ini.get(s, k).unwrap_or_else(|| default_of(s, k)).to_string();
    fn or_default<T, F: Fn(&str) -> Option<T>>(section: &str, key: &str, value: String, f: F) -> T {
        match f(&value) {
            Some(v) => v,
            None => {
                log::warn!("Failed to read \"{key}: {value}\" in [{section}]");
                f(default_of(section, key)).expect("valid default")
            }
        }
    }
    Settings {
        mountpoint: raw("mount", "mountpoint"),
        mode: or_default("mount", "mode", raw("mount", "mode"), Mode::parse),
        refresh_seconds: or_default("mount", "refresh_seconds", raw("mount", "refresh_seconds"), |v| {
            v.trim().parse().ok()
        }),
        template_alpha: or_default("render", "template_alpha", raw("render", "template_alpha"), |v| {
            v.trim().parse().ok()
        }),
        documents_mb: or_default("cache", "documents_mb", raw("cache", "documents_mb"), |v| {
            v.trim().parse().ok()
        }),
        backup_folder: raw("backup", "folder"),
        backup_auto: or_default("backup", "auto", raw("backup", "auto"), parse_bool),
        welcome_shown: or_default("welcome", "shown", raw("welcome", "shown"), parse_bool),
        updates_check: or_default("updates", "check", raw("updates", "check"), parse_bool),
        tray_show: or_default("tray", "show", raw("tray", "show"), parse_bool),
    }
}

/// Change one setting in the config file, keeping the others.
pub fn set_option(section: &str, key: &str, value: &str) -> std::io::Result<()> {
    let path = paths::config_file();
    let mut ini = read_file(&path);
    ini.set(section, key, value);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, ini.to_text())
}

pub fn set_bool(section: &str, key: &str, value: bool) -> std::io::Result<()> {
    set_option(section, key, if value { "true" } else { "false" })
}

pub fn default_text() -> String {
    let mut ini = Ini::default();
    for (section, entries) in DEFAULTS {
        for (k, v) in *entries {
            ini.set(section, k, v);
        }
    }
    ini.to_text()
}

pub fn write_default_config() -> std::io::Result<()> {
    let path = paths::config_file();
    if path.exists() {
        log::warn!("{} already exists; output to stdout instead", path.display());
        println!("\n{}", default_text());
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    println!("Writing config to {}", path.display());
    std::fs::write(&path, default_text())
}

/// How long to wait between checks of the cloud, or None for never.
pub fn refresh_seconds() -> Option<u64> {
    let s = load().refresh_seconds;
    if s > 0 {
        Some(s.max(30) as u64)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_configparser_files() {
        let ini = Ini::parse("[mount]\nMode = raw\nrefresh_seconds: 90\n; comment\n[backup]\nauto = no\n");
        assert_eq!(ini.get("mount", "mode"), Some("raw"));
        assert_eq!(ini.get("mount", "refresh_seconds"), Some("90"));
        assert_eq!(ini.get("backup", "auto"), Some("no"));
        let text = ini.to_text();
        assert!(text.contains("[mount]\nmode = raw\n"));
    }

    #[test]
    fn default_text_round_trips() {
        let ini = Ini::parse(&default_text());
        assert_eq!(ini.get("render", "template_alpha"), Some("0.3"));
        assert_eq!(ini.get("mount", "mountpoint"), Some(""));
    }
}

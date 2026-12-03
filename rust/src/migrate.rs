//! Moving an installation over from RMfuse, rM Drive's former name.  Run at
//! every start; it only does something once.

use std::path::PathBuf;
use std::process::Command;

use crate::{config, paths, service};

const OLD: &str = "rmfuse";
const NEW: &str = "rmdrive";
const OLD_UNIT: &str = "rmfuse.service";
const OLD_MOUNTPOINT: &str = "~/remarkable";
pub const NEW_MOUNTPOINT: &str = "~/reMarkable";

fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn move_settings() -> bool {
    let (old, new) = (paths::config_home().join(OLD), paths::config_home().join(NEW));
    if !old.is_dir() || new.exists() {
        return false;
    }
    if std::fs::rename(&old, &new).is_err() && copy_dir(&old, &new).is_ok() {
        let _ = std::fs::remove_dir_all(&old);
    }
    log::info!("Moved settings from {} to {}", old.display(), new.display());
    true
}

fn remove_old_cache() {
    let old = paths::cache_home().join(OLD);
    if old.is_dir() {
        let _ = std::fs::remove_dir_all(&old);
        log::info!("Removed the old cache {}", old.display());
    }
}

fn old_unit_path() -> PathBuf {
    paths::config_home().join("systemd/user").join(OLD_UNIT)
}

fn old_mountpoint() -> Option<String> {
    let text = std::fs::read_to_string(old_unit_path()).ok()?;
    text.lines()
        .find(|l| l.starts_with("ExecStart=") && l.contains(" -v "))
        .map(|l| l.split_once(" -v ").unwrap().1.trim().trim_matches('"').to_string())
}

fn systemctl_status(args: &[&str]) -> (bool, String) {
    match Command::new("systemctl").arg("--user").args(args).output() {
        Ok(o) => (o.status.success(), String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Err(_) => (false, String::new()),
    }
}

fn switch_autostart(default_mountpoint: &str) -> bool {
    let path = old_unit_path();
    if !path.exists() {
        return false;
    }
    let enabled = systemctl_status(&["is-enabled", OLD_UNIT]).1 == "enabled";
    let mut mountpoint = old_mountpoint().unwrap_or_else(|| default_mountpoint.into());
    if paths::expand_user(&mountpoint) == paths::expand_user(OLD_MOUNTPOINT) {
        mountpoint = NEW_MOUNTPOINT.into();
    }
    if enabled {
        if let Err(e) = service::enable(&paths::expand_user(&mountpoint), false) {
            log::warn!("Could not switch start at login to rM Drive: {e}");
            return false;
        }
        systemctl_status(&["disable", OLD_UNIT]);
    }
    if systemctl_status(&["is-active", "--quiet", OLD_UNIT]).0 {
        return true; // Keeps its file until it no longer runs
    }
    let _ = std::fs::remove_file(&path);
    systemctl_status(&["daemon-reload"]);
    log::info!("Start at login now uses rmdrive.service");
    true
}

fn switch_menu_entry() -> bool {
    let old_entry = paths::data_home().join("applications").join(format!("{OLD}.desktop"));
    if !old_entry.exists() {
        return false;
    }
    let _ = std::fs::remove_file(&old_entry);
    let _ = std::fs::remove_file(paths::data_home().join(format!("icons/hicolor/scalable/apps/{OLD}.svg")));
    if let Err(e) = service::install_menu_entry() {
        log::warn!("Could not add rM Drive to the app menu: {e}");
    }
    true
}

fn remove_old_mountpoint() -> bool {
    let old = paths::expand_user(OLD_MOUNTPOINT);
    let chosen = config::load().mountpoint;
    if !chosen.is_empty() && paths::expand_user(&chosen) == old {
        return false;
    }
    if old.is_dir() && !paths::is_mount(&old) && std::fs::read_dir(&old).map(|mut d| d.next().is_none()).unwrap_or(false) {
        return std::fs::remove_dir(&old).is_ok();
    }
    false
}

pub fn migrate() {
    move_settings();
    remove_old_cache();
    switch_autostart(NEW_MOUNTPOINT);
    switch_menu_entry();
    remove_old_mountpoint();
}

//! Starting rM Drive at login (a systemd user service) and the app menu entry.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::paths;

pub const UNIT_NAME: &str = "rmdrive.service";
const DESKTOP_FILE: &str = "rmdrive.desktop";
/// The settings window's own entry; its name is the window's app id, so
/// the desktop shows the right icon and name for the window.
const SETTINGS_DESKTOP_FILE: &str = "rmdrive-settings.desktop";
const ICON: &[u8] = include_bytes!("../../rmdrive/icons/rmdrive.svg");

pub fn unit_path() -> PathBuf {
    paths::config_home().join("systemd").join("user").join(UNIT_NAME)
}

pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    })
}

/// The command that runs rM Drive, preferring the stable link the installer
/// puts in ~/.local/bin.
fn rmdrive_command() -> String {
    let link = paths::home().join(".local/bin/rmdrive");
    if link.exists() {
        return link.display().to_string();
    }
    if let Some(found) = which("rmdrive") {
        return found.display().to_string();
    }
    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "rmdrive".into())
}

pub fn unit_text(mountpoint: &Path) -> String {
    let mountpoint = std::fs::canonicalize(mountpoint).unwrap_or_else(|_| mountpoint.to_path_buf());
    let mountpoint = mountpoint.display();
    let fusermount = which("fusermount3")
        .or_else(|| which("fusermount"))
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "fusermount3".into());
    format!(
        "[Unit]
Description=rM Drive: reMarkable Cloud as a folder
Documentation=https://github.com/KlimaRitter/rmdrive
After=graphical-session.target network-online.target
PartOf=graphical-session.target

[Service]
Type=simple
ExecStartPre=-{fusermount} -uz \"{mountpoint}\"
ExecStartPre=/usr/bin/mkdir -p \"{mountpoint}\"
ExecStart={} -v \"{mountpoint}\"
ExecStopPost=-{fusermount} -uz \"{mountpoint}\"
Restart=on-failure
RestartSec=10

[Install]
WantedBy=graphical-session.target
",
        rmdrive_command()
    )
}

pub fn systemctl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("systemctl").arg("--user").args(args).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if err.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { err };
        return Err(if msg.is_empty() { format!("systemctl {} failed", args.join(" ")) } else { msg });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn is_enabled() -> bool {
    unit_path().exists()
        && Command::new("systemctl")
            .args(["--user", "is-enabled", UNIT_NAME])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "enabled")
            .unwrap_or(false)
}

pub fn enable(mountpoint: &Path, start: bool) -> Result<(), String> {
    let path = unit_path();
    std::fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&path, unit_text(mountpoint)).map_err(|e| e.to_string())?;
    systemctl(&["daemon-reload"])?;
    let mut args = vec!["enable"];
    if start {
        args.push("--now");
    }
    args.push(UNIT_NAME);
    systemctl(&args).map(|_| ())
}

pub fn disable(stop: bool) -> Result<(), String> {
    if !unit_path().exists() {
        return Ok(());
    }
    let mut args = vec!["disable"];
    if stop {
        args.push("--now");
    }
    args.push(UNIT_NAME);
    systemctl(&args).map(|_| ())
}

/// True if this process is the rmdrive service itself.
pub fn running_under_systemd() -> bool {
    if std::env::var_os("INVOCATION_ID").is_none() {
        return false;
    }
    let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", std::process::id())).unwrap_or_default();
    cgroup.contains("rmdrive.service") || cgroup.contains("rmfuse.service")
}

// App menu entry ---------------------------------------------------------------

pub fn desktop_entry_path() -> PathBuf {
    paths::data_home().join("applications").join(DESKTOP_FILE)
}

pub fn icon_path() -> PathBuf {
    paths::data_home().join("icons/hicolor/scalable/apps/rmdrive.svg")
}

const KEYWORDS: &[&str] = &[
    "remarkable", "rm", "rmdrive", "rmfuse", "rm drive", "tablet", "e-ink", "eink", "paper", "notes", "notebook",
    "handwriting", "annotations", "pdf", "epub", "ebook", "cloud", "sync", "backup", "files", "folder", "drive",
    "upload", "download",
];
const KEYWORDS_DE: &[&str] = &[
    "remarkable", "rm", "rmdrive", "rmfuse", "rm drive", "Tablet", "E-Ink", "Papier", "Notizen", "Notizbuch",
    "Handschrift", "Anmerkungen", "PDF", "EPUB", "E-Book", "Cloud", "Synchronisieren", "Sicherung", "Backup",
    "Dateien", "Ordner", "Laufwerk", "Hochladen", "Herunterladen",
];

pub fn desktop_entry_text() -> String {
    format!(
        "[Desktop Entry]
Type=Application
Name=rM Drive
GenericName=reMarkable Cloud
GenericName[de]=reMarkable-Cloud
Comment=Open the files in your reMarkable Cloud as a folder
Comment[de]=Die Dateien deiner reMarkable-Cloud als Ordner öffnen
Exec={} --launch
Icon=rmdrive
Terminal=false
Categories=Utility;FileTools;
Keywords={};
Keywords[de]={};
StartupNotify=false
X-GNOME-UsesNotifications=true
{}",
        rmdrive_command(),
        KEYWORDS.join(";"),
        KEYWORDS_DE.join(";"),
        if cfg!(feature = "gui") {
            format!("Actions=settings;\n\n[Desktop Action settings]\nName=Settings\nName[de]=Einstellungen\nExec={} --settings\n", rmdrive_command())
        } else {
            String::new()
        }
    )
}

pub fn settings_entry_path() -> PathBuf {
    paths::data_home()
        .join("applications")
        .join(SETTINGS_DESKTOP_FILE)
}

pub fn settings_entry_text() -> String {
    format!(
        "[Desktop Entry]
Type=Application
Name=rM Drive Settings
Name[de]=rM Drive Einstellungen
Comment=Change how rM Drive shows, syncs and backs up your reMarkable files
Comment[de]=Einstellen, wie rM Drive deine reMarkable-Dateien zeigt, synchronisiert und sichert
Exec={} --settings
Icon=rmdrive
Terminal=false
Categories=Settings;Utility;
Keywords=remarkable;rmdrive;rm drive;settings;preferences;backup;sync;
Keywords[de]=remarkable;rmdrive;rm drive;Einstellungen;Sicherung;Backup;Synchronisieren;
StartupNotify=true
",
        rmdrive_command()
    )
}

fn refresh_menus() {
    let apps = desktop_entry_path().parent().unwrap().display().to_string();
    let icons = paths::data_home().join("icons/hicolor").display().to_string();
    for cmd in [vec!["update-desktop-database", &apps], vec!["gtk-update-icon-cache", "-f", "-t", &icons]] {
        if which(cmd[0]).is_some() {
            let _ = Command::new(cmd[0]).args(&cmd[1..]).output();
        }
    }
}

pub fn install_menu_entry() -> std::io::Result<PathBuf> {
    let (entry, icon) = (desktop_entry_path(), icon_path());
    std::fs::create_dir_all(entry.parent().unwrap())?;
    std::fs::create_dir_all(icon.parent().unwrap())?;
    std::fs::write(&icon, ICON)?;
    std::fs::write(&entry, desktop_entry_text())?;
    if cfg!(feature = "gui") {
        std::fs::write(settings_entry_path(), settings_entry_text())?;
    }
    refresh_menus();
    Ok(entry)
}

pub fn remove_menu_entry() {
    for p in [desktop_entry_path(), settings_entry_path(), icon_path()] {
        let _ = std::fs::remove_file(p);
    }
    refresh_menus();
}

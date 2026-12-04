//! Small questions in a window (zenity or kdialog) or in the terminal.

use std::process::{Command, Stdio};

use crate::service::which;

fn has_display() -> bool {
    std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

fn use_kdialog() -> bool {
    which("kdialog").is_some() && (std::env::var_os("KDE_FULL_SESSION").is_some() || which("zenity").is_none())
}

pub fn graphical_prompt_available() -> bool {
    has_display() && (which("zenity").is_some() || which("kdialog").is_some())
}

fn run(cmd: &[&str]) -> Option<String> {
    let out = Command::new(cmd[0]).args(&cmd[1..]).stdin(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

/// Ask for a line of text in a small window; None if cancelled.
pub fn ask_graphically(text: &str) -> Option<String> {
    if use_kdialog() {
        run(&["kdialog", "--title", "rM Drive", "--inputbox", text])
    } else {
        run(&["zenity", "--entry", "--title=rM Drive", &format!("--text={text}"), "--width=420"])
    }
}

/// Let the user pick a folder; None if cancelled or there is no way to ask.
pub fn choose_folder(title: &str, start: &str) -> Option<String> {
    if !has_display() {
        return None;
    }
    if use_kdialog() {
        run(&["kdialog", "--title", title, "--getexistingdirectory", start])
    } else if which("zenity").is_some() {
        run(&[
            "zenity",
            "--file-selection",
            "--directory",
            &format!("--title={title}"),
            &format!("--filename={}/", start.trim_end_matches('/')),
        ])
    } else {
        None
    }
}

/// Let the user pick a file; None if cancelled or there is no way to ask.
#[cfg(feature = "gui")]
pub fn choose_file(title: &str, start: &str) -> Option<String> {
    if !has_display() {
        return None;
    }
    if use_kdialog() {
        run(&["kdialog", "--title", title, "--getopenfilename", start])
    } else if which("zenity").is_some() {
        run(&[
            "zenity",
            "--file-selection",
            &format!("--title={title}"),
            &format!("--filename={}/", start.trim_end_matches('/')),
        ])
    } else {
        None
    }
}

/// Open a file, folder or web address with the desktop's default program.
/// An activation token lets a Wayland compositor raise the new window.
pub fn open_path(path: &str, token: Option<&str>) {
    let mut cmd = Command::new("xdg-open");
    cmd.arg(path).stdout(Stdio::null()).stderr(Stdio::null()).stdin(Stdio::null());
    if let Some(t) = token {
        cmd.env("XDG_ACTIVATION_TOKEN", t).env("DESKTOP_STARTUP_ID", t);
    }
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
    match cmd.spawn() {
        // Reap it in the background so it doesn't linger as a zombie
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => crate::status::status().notify("rM Drive", &format!("Could not open the folder: {e}")),
    }
}

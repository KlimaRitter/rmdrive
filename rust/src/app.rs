//! The running rM Drive: what the tray menu, the welcome page and the
//! background jobs act on.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::Notify;

use crate::cloud::tree::{Tree, ROOT_ID};
use crate::config::{self, Mode};
use crate::fs::RmFs;
use crate::status::{ago, status};
use crate::{backup, dialogs, service, updates};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PROJECT_URL: &str = "https://github.com/KlimaRitter/rmdrive";
pub const REMINDER: &str =
    "This computer stays listed among your devices on my.remarkable.com until you remove it there.";

pub const MODES: [(&str, &str, &str); 3] = [
    (
        "annot",
        "PDF with handwriting",
        "Every document is a PDF with your handwriting drawn in. Best for reading, printing and sharing.",
    ),
    (
        "orig",
        "Original files",
        "PDFs and EPUBs exactly as you uploaded them, without handwriting; notebooks still appear as PDFs.",
    ),
    (
        "raw",
        "reMarkable files (.zip)",
        "Each document as a .zip of everything the tablet stores. For copying whole documents, handwriting and all, between folders or accounts.",
    ),
];
pub const REFRESH_CHOICES: [(i64, &str); 5] = [
    (30, "Every 30 seconds"),
    (60, "Every minute"),
    (300, "Every 5 minutes"),
    (900, "Every 15 minutes"),
    (0, "Only when I choose Sync now"),
];

pub struct App {
    pub fs: Arc<RmFs>,
    pub tree: Arc<Tree>,
    pub mountpoint: PathBuf,
    auto_backup: AtomicBool,
    /// The cloud's root hash at the last automatic backup
    backed_up_root: Mutex<Option<String>>,
    backing_up: AtomicBool,
    backup_task: Arc<Mutex<Option<String>>>,
    announced: Mutex<Option<String>>,
    pub quit: Notify,
    pub welcome: crate::welcome::WelcomeServer,
}

impl App {
    pub fn new(fs: Arc<RmFs>, mountpoint: PathBuf) -> Arc<App> {
        Arc::new(App {
            tree: fs.tree.clone(),
            fs,
            mountpoint,
            auto_backup: AtomicBool::new(config::load().backup_auto),
            backed_up_root: Mutex::new(None),
            backing_up: AtomicBool::new(false),
            backup_task: Arc::new(Mutex::new(None)),
            announced: Mutex::new(None),
            quit: Notify::new(),
            welcome: crate::welcome::WelcomeServer::new(),
        })
    }

    pub fn open_folder(&self, token: Option<&str>) {
        dialogs::open_path(&self.mountpoint.display().to_string(), token);
    }

    pub fn set_mode(&self, mode: Mode) {
        self.fs.set_mode(mode);
    }

    // Backups ------------------------------------------------------------------

    pub fn auto_backup(&self) -> bool {
        self.auto_backup.load(Ordering::Relaxed)
    }

    pub fn set_auto_backup(&self, enable: bool, quiet: bool) {
        if let Err(e) = config::set_bool("backup", "auto", enable) {
            log::warn!("Could not save settings: {e}");
        }
        self.auto_backup.store(enable, Ordering::Relaxed);
        status().changed();
        if quiet {
            return;
        }
        if enable {
            status().notify(
                "Automatic backups are on",
                &format!("Documents are saved to {} when they change.", backup::default_folder().display()),
            );
        } else {
            status().notify("Automatic backups are off", "");
        }
    }

    pub fn backup_folder_changed(&self) {
        *self.backed_up_root.lock().unwrap() = None; // Fill the new folder at the next check
    }

    /// (text of a backup under way, time of the last backup)
    pub fn backup_status(&self) -> (Option<String>, Option<f64>) {
        (self.backup_task.lock().unwrap().clone(), backup::last_backup(None))
    }

    pub fn backup_line(&self) -> String {
        if !self.auto_backup() {
            return "Automatic backups are off".into();
        }
        match self.backup_status() {
            (Some(busy), _) => busy,
            (None, Some(last)) => format!("Last backup: {}", ago(last)),
            (None, None) => "No backup yet".into(),
        }
    }

    /// Back up everything.  `quiet` (automatic backups) only reports problems.
    pub async fn back_up_now(&self, quiet: bool) -> Option<backup::BackupResult> {
        if self.backing_up.swap(true, Ordering::SeqCst) {
            if !quiet {
                status().notify("A backup is already running", "");
            }
            return None;
        }
        let busy = Arc::new(status().busy("Backing up"));
        *self.backup_task.lock().unwrap() = Some("Backing up".into());
        let task = self.backup_task.clone();
        let b = busy.clone();
        let progress = move |done: usize, total: usize| {
            let text = format!("Backing up · {done} of {total} documents");
            *task.lock().unwrap() = Some(text.clone());
            b.set(&text);
        };
        let result = backup::backup(&self.tree, None, progress).await;
        *self.backup_task.lock().unwrap() = None;
        drop(busy);
        self.backing_up.store(false, Ordering::SeqCst);
        match result {
            Err(e) => {
                status().notify_keyed("Backup failed", &e.to_string(), true, None, None);
                None
            }
            Ok(r) => {
                if !r.failed.is_empty() {
                    status().notify_keyed(
                        "Backup finished with problems",
                        &format!("{} documents could not be saved.", r.failed.len()),
                        true,
                        None,
                        None,
                    );
                } else if !quiet {
                    status().notify_keyed(
                        "Backup done",
                        &format!("{}, in {}", r.summary(), backup::default_folder().display()),
                        false,
                        Some("complete"),
                        None,
                    );
                }
                Some(r)
            }
        }
    }

    pub async fn change_backup_folder(&self) {
        let start = backup::default_folder().display().to_string();
        let folder = tokio::task::spawn_blocking(move || dialogs::choose_folder("Where should backups go?", &start))
            .await
            .ok()
            .flatten();
        let Some(folder) = folder else { return };
        if let Err(e) = config::set_option("backup", "folder", &folder) {
            status().notify("rM Drive", &format!("Could not save settings: {e}"));
            return;
        }
        self.backup_folder_changed();
        status().notify("Backups now go to", &folder);
    }

    /// Back up whenever the file list has changed.
    pub async fn backup_on_changes(self: Arc<Self>) {
        let mut retry_at = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(config::refresh_seconds().unwrap_or(3600))).await;
            let current = match self.tree.get_by_id(ROOT_ID).await {
                Ok(_) => self.tree.root_hash(),
                Err(_) => None,
            };
            let last = self.backed_up_root.lock().unwrap().clone();
            if self.auto_backup() && current.is_some() && current != last && Instant::now() >= retry_at {
                match self.back_up_now(true).await {
                    Some(r) if r.failed.is_empty() => *self.backed_up_root.lock().unwrap() = r.root_hash,
                    _ => retry_at = Instant::now() + Duration::from_secs(3600),
                }
            }
        }
    }

    // Updates ------------------------------------------------------------------

    pub async fn check_updates_now(&self, manual: bool) -> Option<(String, Option<u64>)> {
        let Some(info) = updates::install_info() else {
            if manual {
                status().notify(
                    "rM Drive",
                    "This copy was not installed with the installer, so it can't update itself.",
                );
            }
            return None;
        };
        let found = {
            let _busy = status().busy("Checking for updates");
            match updates::latest(&info).await {
                Ok(f) => f,
                Err(e) => {
                    log::debug!("Update check failed: {e}");
                    if manual {
                        status().notify("Could not check for updates", &e.to_string());
                    }
                    return status().update();
                }
            }
        };
        status().set_update(found.clone());
        let mut announced = self.announced.lock().unwrap();
        match &found {
            Some((commit, _)) if manual || announced.as_deref() != Some(commit) => {
                *announced = Some(commit.clone());
                status().notify("An update for rM Drive is available", "Install it from the rM Drive menu in the top bar.");
            }
            None if manual => status().notify("rM Drive is up to date", "You are using the newest version."),
            _ => {}
        }
        found
    }

    pub async fn check_for_updates(self: Arc<Self>) {
        if updates::install_info().is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(updates::FIRST_CHECK_SECONDS)).await;
        loop {
            if !config::load().updates_check {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                continue;
            }
            self.check_updates_now(false).await;
            tokio::time::sleep(Duration::from_secs(updates::CHECK_EVERY_SECONDS)).await;
        }
    }

    pub async fn install_update(&self) {
        status().notify("Updating rM Drive…", "This takes a moment.");
        let child = match updates::start_update() {
            Ok(Some(c)) => c,
            Ok(None) => return, // The service restarts itself with the new version
            Err(e) => {
                status().notify_keyed("rM Drive could not be updated", &e.to_string(), true, None, None);
                return;
            }
        };
        let out = tokio::task::spawn_blocking(move || child.wait_with_output()).await;
        match out {
            Ok(Ok(o)) if o.status.success() => {
                status().set_update(None);
                status().notify_keyed(
                    "rM Drive was updated",
                    "Quit and start it again to use the new version.",
                    false,
                    Some("complete"),
                    None,
                );
            }
            Ok(Ok(o)) => {
                let text = String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr);
                let last = text.trim().lines().last().unwrap_or("").to_string();
                status().notify_keyed("rM Drive could not be updated", &last, true, None, None);
            }
            _ => status().notify_keyed("rM Drive could not be updated", "", true, None, None),
        }
    }

    // Autostart and logout -----------------------------------------------------

    pub fn set_autostart(&self, enable: bool) -> Result<(), String> {
        if enable {
            service::enable(&self.mountpoint, false)
        } else {
            service::disable(false)
        }
    }

    pub async fn logout(&self) {
        let confirmed = tokio::task::spawn_blocking(|| {
            dialogs::ask_question(
                "Log out of the reMarkable Cloud?\n\nThis unmounts the folder, stops rM Drive starting at login, and forgets the login on this computer.  You will need a new one-time code to use rM Drive again.",
            )
        })
        .await
        .unwrap_or(false);
        if confirmed {
            self.logout_confirmed().await;
        }
    }

    // Settings (the welcome page and the settings window) --------------------

    pub fn current_settings(&self) -> Value {
        let mut v = settings_json(&self.mountpoint, self.auto_backup());
        v["running"] = json!(true);
        let busy = self.backup_status().0;
        v["backing_up"] = json!(busy.is_some());
        if let Some(busy) = busy {
            v["last_backup"] = json!(busy);
        }
        let (state, mut text) = status().summary();
        if state == crate::status::State::Ok {
            if let Some(synced) = status().last_sync() {
                text = format!("Connected · synced {}", ago(synced));
            }
        }
        v["status_text"] = json!(text);
        v["status_state"] = json!(match state {
            crate::status::State::Ok => "ok",
            crate::status::State::Error => "error",
            _ => "busy",
        });
        v["update_available"] = json!(status().update().is_some());
        v
    }

    /// Save and apply changes from the welcome page or settings window.
    /// Returns the settings.
    pub async fn apply_settings(&self, changes: &Value) -> Result<Value, String> {
        save_settings(changes, &self.mountpoint, Some(self)).await?;
        Ok(self.current_settings())
    }

    /// Log out without asking first (the caller already did).
    pub async fn logout_confirmed(&self) {
        if let Err(e) = tokio::task::spawn_blocking(|| service::disable(false))
            .await
            .unwrap_or(Ok(()))
        {
            log::warn!("Could not turn off autostart: {e}");
        }
        forget_everything();
        status().notify("Logged out of the reMarkable Cloud", REMINDER);
        tokio::time::sleep(Duration::from_millis(500)).await;
        self.quit.notify_one();
    }
}

/// The settings, as the welcome page and the settings window show them.
pub fn settings_json(mountpoint: &std::path::Path, backup_auto: bool) -> Value {
    let settings = config::load();
    let last = backup::last_backup(None);
    json!({
        "mode": settings.mode.name(),
        "mountpoint": mountpoint.display().to_string(),
        "backup_auto": backup_auto,
        "backup_folder": backup::default_folder().display().to_string(),
        "last_backup": match last { Some(l) => format!("Last backup {}", ago(l)), None => "No backup yet".into() },
        "autostart": service::is_enabled(),
        "autostart_available": service::which("systemctl").is_some(),
        "refresh_seconds": settings.refresh_seconds,
        "check_updates": settings.updates_check,
        "template_alpha": settings.template_alpha,
        "cache_mb": settings.documents_mb,
        "version": VERSION,
        "can_update": updates::install_info().is_some(),
        "running": false,
    })
}

/// Save changes to the settings.  With `live`, also apply them to the
/// running rM Drive; without, they take effect when it next starts.
pub async fn save_settings(
    changes: &Value,
    mountpoint: &std::path::Path,
    live: Option<&App>,
) -> Result<(), String> {
    let io = |e: std::io::Error| e.to_string();
    let number = |v: &Value| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    };
    if let Some(mode) = changes.get("mode") {
        let text = match mode {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let mode = Mode::parse(&text).ok_or_else(|| format!("'{text}' is not a valid FSMode"))?;
        if mode != Mode::Meta {
            config::set_option("mount", "mode", mode.name()).map_err(io)?;
            if let Some(app) = live {
                app.fs.set_mode(mode);
            }
        }
    }
    if let Some(v) = changes.get("refresh_seconds") {
        let seconds = v
            .as_i64()
            .or_else(|| number(v).map(|f| f as i64))
            .ok_or_else(|| format!("invalid literal for int(): {v}"))?;
        let value = if seconds <= 0 { 0 } else { seconds.max(30) };
        config::set_option("mount", "refresh_seconds", &value.to_string()).map_err(io)?;
    }
    if let Some(v) = changes.get("check_updates") {
        config::set_bool("updates", "check", truthy(v)).map_err(io)?;
    }
    if let Some(v) = changes.get("template_alpha") {
        let alpha = number(v)
            .filter(|a| a.is_finite())
            .ok_or_else(|| format!("Not a number: {v}"))?;
        let alpha = (alpha.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        config::set_option("render", "template_alpha", &alpha.to_string()).map_err(io)?;
    }
    if let Some(v) = changes.get("cache_mb") {
        let mb = number(v)
            .filter(|m| m.is_finite())
            .ok_or_else(|| format!("Not a number: {v}"))?;
        config::set_option("cache", "documents_mb", &(mb.max(0.0) as i64).to_string())
            .map_err(io)?;
    }
    if let Some(folder) = changes.get("backup_folder").filter(|v| truthy(v)) {
        let text = folder
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| folder.to_string());
        let path = crate::paths::expand_user(text.trim());
        if !path.is_absolute() {
            return Err("The backup folder must be a full path, like /home/you/backup".into());
        }
        if path != backup::default_folder() {
            config::set_option("backup", "folder", &path.display().to_string()).map_err(io)?;
            if let Some(app) = live {
                app.backup_folder_changed();
            }
        }
    }
    if let Some(v) = changes.get("backup_auto") {
        let on = truthy(v);
        match live {
            Some(app) if on != app.auto_backup() => app.set_auto_backup(on, true),
            Some(_) => {}
            None => config::set_bool("backup", "auto", on).map_err(io)?,
        }
    }
    if let Some(v) = changes.get("autostart") {
        let on = truthy(v);
        if on != service::is_enabled() {
            let mp = mountpoint.to_path_buf();
            tokio::task::spawn_blocking(move || {
                if on {
                    service::enable(&mp, false)
                } else {
                    service::disable(false)
                }
            })
            .await
            .map_err(|e| e.to_string())??;
        }
    }
    config::set_bool("welcome", "shown", true).map_err(io)?;
    if live.is_some() {
        status().changed();
    }
    Ok(())
}

/// Python's bool(): what counts as "on" in a JSON value.
fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Forget the login and the cached file list and documents.  Returns the
/// files removed.
pub fn forget_everything() -> Vec<PathBuf> {
    let mut removed = crate::cloud::auth::forget_login();
    removed.extend(crate::cloud::cache::clear());
    removed.extend(crate::rendercache::clear());
    removed
}

/// True until the welcome screen has been shown once.
pub fn first_run() -> bool {
    !config::load().welcome_shown
}

pub fn mark_shown() {
    if let Err(e) = config::set_bool("welcome", "shown", true) {
        log::warn!("Could not save settings: {e}");
    }
}

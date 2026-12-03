//! Tray icon (StatusNotifierItem, via ksni) and desktop notifications
//! (org.freedesktop.Notifications, via zbus).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem, SubMenu};
use ksni::{MenuItem, TrayMethods};
use tokio::sync::{mpsc, Notify};
use zbus::zvariant::Value as ZValue;

use crate::app::App;
use crate::config::Mode;
use crate::status::{ago, status, Notification, State};

/// The ways of showing documents offered in the menu (the metadata mode is
/// only reachable through the .mode file)
const MODES: [(Mode, &str); 3] =
    [(Mode::Annot, "PDF with handwriting"), (Mode::Orig, "Original files"), (Mode::Raw, "reMarkable files (.zip)")];

const SYMBOLIC: &[(&str, &[u8])] = &[
    ("rmdrive-starting-symbolic.svg", include_bytes!("../../rmdrive/icons/rmdrive-starting-symbolic.svg")),
    ("rmdrive-ok-symbolic.svg", include_bytes!("../../rmdrive/icons/rmdrive-ok-symbolic.svg")),
    ("rmdrive-busy-symbolic.svg", include_bytes!("../../rmdrive/icons/rmdrive-busy-symbolic.svg")),
    ("rmdrive-error-symbolic.svg", include_bytes!("../../rmdrive/icons/rmdrive-error-symbolic.svg")),
    ("rmdrive.svg", include_bytes!("../../rmdrive/icons/rmdrive.svg")),
];

fn menu_icon(name: &str) -> Vec<u8> {
    match name {
        "status-ok" => include_bytes!("../../rmdrive/icons/menu/status-ok.png").to_vec(),
        "status-busy" => include_bytes!("../../rmdrive/icons/menu/status-busy.png").to_vec(),
        "status-error" => include_bytes!("../../rmdrive/icons/menu/status-error.png").to_vec(),
        "update" => include_bytes!("../../rmdrive/icons/menu/update.png").to_vec(),
        "check-update" => include_bytes!("../../rmdrive/icons/menu/check-update.png").to_vec(),
        "welcome" => include_bytes!("../../rmdrive/icons/menu/welcome.png").to_vec(),
        _ => Vec::new(),
    }
}

fn icon_name(state: State) -> &'static str {
    match state {
        State::Starting => "rmdrive-starting-symbolic",
        State::Ok => "rmdrive-ok-symbolic",
        State::Busy => "rmdrive-busy-symbolic",
        State::Error => "rmdrive-error-symbolic",
    }
}

fn status_image(state: State) -> &'static str {
    match state {
        State::Ok => "status-ok",
        State::Error => "status-error",
        State::Busy | State::Starting => "status-busy",
    }
}

/// The icons, written where the tray host can read them (a panel looks
/// icons up by name in IconThemePath).
fn icon_dir() -> PathBuf {
    let dir = crate::paths::cache_home().join("rmdrive").join("icons");
    let _ = std::fs::create_dir_all(&dir);
    for (name, data) in SYMBOLIC {
        let path = dir.join(name);
        if std::fs::read(&path).ok().as_deref() != Some(*data) {
            let _ = std::fs::write(path, data);
        }
    }
    dir
}

struct RmTray {
    app: Arc<App>,
    icon_dir: String,
    registered: Arc<AtomicBool>,
    tried: Arc<Notify>,
}

impl RmTray {
    fn run_task<F: std::future::Future<Output = ()> + Send + 'static>(&self, f: impl FnOnce(Arc<App>) -> F) {
        tokio::spawn(f(self.app.clone()));
    }
}

fn token() -> Option<String> {
    ksni::current_xdg_activation_token().or_else(|| {
        // KDE may deliver the token slightly after the event
        std::thread::sleep(Duration::from_millis(1));
        ksni::current_xdg_activation_token()
    })
}

/// Show a folder in the file manager (in front, through FileManager1), or
/// fall back to xdg-open.
pub async fn show_folder(folder: PathBuf, token: Option<String>) {
    let uri = format!("file://{}", folder.display());
    let shown = async {
        let conn = zbus::Connection::session().await?;
        conn.call_method(
            Some("org.freedesktop.FileManager1"),
            "/org/freedesktop/FileManager1",
            Some("org.freedesktop.FileManager1"),
            "ShowFolders",
            &(vec![uri.as_str()], token.as_deref().unwrap_or("")),
        )
        .await?;
        Ok::<_, zbus::Error>(())
    };
    match tokio::time::timeout(Duration::from_secs(5), shown).await {
        Ok(Ok(())) => {}
        other => {
            log::debug!("FileManager1 not available: {other:?}");
            crate::dialogs::open_path(&folder.display().to_string(), token.as_deref());
        }
    }
}

fn item(label: impl Into<String>, icon: &str, activate: impl Fn(&mut RmTray) + Send + 'static) -> MenuItem<RmTray> {
    StandardItem { label: label.into(), icon_name: icon.into(), activate: Box::new(activate), ..Default::default() }.into()
}

fn image_item(label: impl Into<String>, image: &str, activate: impl Fn(&mut RmTray) + Send + 'static) -> MenuItem<RmTray> {
    StandardItem { label: label.into(), icon_data: menu_icon(image), activate: Box::new(activate), ..Default::default() }
        .into()
}

fn line(label: impl Into<String>, image: Option<&str>) -> MenuItem<RmTray> {
    StandardItem {
        label: label.into(),
        enabled: false,
        icon_data: image.map(menu_icon).unwrap_or_default(),
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for RmTray {
    fn id(&self) -> String {
        "rmdrive".into()
    }
    fn title(&self) -> String {
        "rM Drive".into()
    }
    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }
    fn status(&self) -> ksni::Status {
        if status().summary().0 == State::Error {
            ksni::Status::NeedsAttention
        } else {
            ksni::Status::Active
        }
    }
    fn icon_theme_path(&self) -> String {
        self.icon_dir.clone()
    }
    fn icon_name(&self) -> String {
        icon_name(status().summary().0).into()
    }
    fn attention_icon_name(&self) -> String {
        icon_name(State::Error).into()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        let (state, text) = status().summary();
        let activities = status().activities();
        ksni::ToolTip {
            icon_name: icon_name(state).into(),
            icon_pixmap: Vec::new(),
            title: "reMarkable Cloud".into(),
            description: if activities.is_empty() { text } else { activities.join("\n") },
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let t = token();
        let folder = self.app.mountpoint.clone();
        tokio::spawn(show_folder(folder, t));
    }
    fn watcher_online(&self) {
        self.registered.store(true, Ordering::SeqCst);
        self.tried.notify_waiters();
        log::info!("Tray icon registered");
    }
    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        if !self.registered.load(Ordering::SeqCst) {
            log::warn!(
                "No system tray found.  On GNOME, install the \"AppIndicator and KStatusNotifierItem Support\" extension."
            );
        }
        self.tried.notify_waiters();
        true // Keep waiting for a tray to appear
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let (state, mut text) = status().summary();
        if state == State::Ok {
            if let Some(synced) = status().last_sync() {
                text = format!("Connected · synced {}", ago(synced));
            }
        }
        let mut menu = vec![line(text, Some(status_image(state)))];
        // Everything under way, one line each: the first is in the status line
        const MAX_ACTIVITY_LINES: usize = 4;
        let all = status().activities();
        let more: Vec<String> = if state == State::Busy { all.into_iter().skip(1).collect() } else { all };
        let mut lines: Vec<String> = more.iter().take(MAX_ACTIVITY_LINES).cloned().collect();
        if more.len() > MAX_ACTIVITY_LINES {
            *lines.last_mut().unwrap() = format!("and {} more", more.len() - MAX_ACTIVITY_LINES + 1);
        }
        menu.extend(lines.into_iter().map(|l| line(l, Some("status-busy"))));
        menu.push(MenuItem::Separator);
        menu.push(item("Open reMarkable folder", "folder-open-symbolic", |t| {
            let tok = token();
            tokio::spawn(show_folder(t.app.mountpoint.clone(), tok));
        }));
        menu.push(item("Sync now", "view-refresh-symbolic", |t| t.run_task(|app| async move { app.fs.refresh().await })));
        match status().update() {
            Some((_, count)) => {
                let changes = match count {
                    Some(n) if n > 0 => format!(" ({n} improvement{})", if n != 1 { "s" } else { "" }),
                    _ => String::new(),
                };
                menu.push(image_item(format!("Install update{changes}"), "update", |t| {
                    t.run_task(|app| async move { app.install_update().await })
                }));
            }
            None => menu.push(image_item("Check for updates", "check-update", |t| {
                t.run_task(|app| async move {
                    app.check_updates_now(true).await;
                })
            })),
        }
        menu.push(MenuItem::Separator);
        menu.push(
            SubMenu {
                label: "Backups".into(),
                icon_name: "document-save-symbolic".into(),
                submenu: vec![
                    line(self.app.backup_line(), None),
                    MenuItem::Separator,
                    CheckmarkItem {
                        label: "Automatic backups".into(),
                        checked: self.app.auto_backup(),
                        activate: Box::new(|t: &mut RmTray| {
                            let on = !t.app.auto_backup();
                            t.app.set_auto_backup(on, false);
                        }),
                        ..Default::default()
                    }
                    .into(),
                    item("Open backup folder", "folder-open-symbolic", |t| {
                        let folder = crate::backup::default_folder();
                        if let Err(e) = std::fs::create_dir_all(&folder) {
                            status().notify("rM Drive", &format!("Could not open the backup folder: {e}"));
                            return;
                        }
                        tokio::spawn(show_folder(folder, token()));
                        let _ = t;
                    }),
                    item("Change folder…", "document-edit-symbolic", |t| {
                        t.run_task(|app| async move { app.change_backup_folder().await })
                    }),
                ],
                ..Default::default()
            }
            .into(),
        );
        let current = self.app.fs.mode();
        let mut settings: Vec<MenuItem<Self>> = Vec::new();
        #[cfg(feature = "gui")]
        {
            settings.push(item(
                "All settings…",
                "preferences-system-symbolic",
                |_| crate::settings_window::open(token().as_deref()),
            ));
            settings.push(MenuItem::Separator);
        }
        settings.push(line("Show documents as", None));
        settings.push(
            RadioGroup {
                selected: MODES.iter().position(|(m, _)| *m == current).unwrap_or(usize::MAX),
                select: Box::new(|t: &mut RmTray, i| t.app.set_mode(MODES[i].0)),
                options: MODES.iter().map(|(_, l)| RadioItem { label: (*l).into(), ..Default::default() }).collect(),
            }
            .into(),
        );
        settings.push(MenuItem::Separator);
        settings.push(
            CheckmarkItem {
                label: "Start at login".into(),
                icon_name: "system-shutdown-symbolic".into(),
                checked: crate::service::is_enabled(),
                activate: Box::new(|t: &mut RmTray| {
                    let app = t.app.clone();
                    tokio::task::spawn_blocking(move || {
                        let enable = !crate::service::is_enabled();
                        match app.set_autostart(enable) {
                            Ok(()) => status().notify(
                                "rM Drive",
                                if enable { "Will start at login" } else { "Will no longer start at login" },
                            ),
                            Err(e) => status().notify_keyed(
                                "rM Drive",
                                &format!("Could not change autostart: {e}"),
                                true,
                                None,
                                None,
                            ),
                        }
                        status().changed();
                    });
                }),
                ..Default::default()
            }
            .into(),
        );
        settings.push(item("Log out…", "system-log-out-symbolic", |t| t.run_task(|app| async move { app.logout().await })));
        menu.push(
            SubMenu {
                label: "Settings".into(),
                icon_name: "emblem-system-symbolic".into(),
                submenu: settings,
                ..Default::default()
            }
            .into(),
        );
        menu.push(image_item("Welcome & setup", "welcome", |t| {
            let tok = token();
            t.run_task(|app| async move { open_welcome(app, tok).await })
        }));
        menu.push(item("About rM Drive", "help-about-symbolic", |_| {
            crate::dialogs::open_path(crate::app::PROJECT_URL, token().as_deref())
        }));
        menu.push(MenuItem::Separator);
        menu.push(item("Quit and unmount", "media-eject-symbolic", |t| t.app.quit.notify_one()));
        menu
    }
}

pub async fn open_welcome(app: Arc<App>, token: Option<String>) {
    match app.welcome.start(app.clone()).await {
        Ok(url) => {
            log::info!("Welcome page at {url}");
            crate::dialogs::open_path(&url, token.as_deref())
        }
        Err(e) => status().notify_keyed("rM Drive", &format!("Could not show the welcome page: {e}"), true, None, None),
    }
}

/// Send notifications from the status to the desktop.
async fn send_notifications(mut rx: mpsc::UnboundedReceiver<Notification>, icon: String) {
    let conn = match zbus::Connection::session().await {
        Ok(c) => c,
        Err(e) => {
            log::info!("No desktop notifications ({e})");
            return;
        }
    };
    while let Some(n) = rx.recv().await {
        let mut hints: HashMap<&str, ZValue> = HashMap::new();
        hints.insert("urgency", ZValue::U8(if n.urgent { 2 } else { 1 }));
        hints.insert("desktop-entry", ZValue::from("rmdrive"));
        match &n.sound {
            Some(s) => {
                hints.insert("sound-name", ZValue::from(s.clone()));
            }
            None => {
                hints.insert("suppress-sound", ZValue::Bool(true));
            }
        }
        let actions: Vec<&str> = Vec::new();
        let result = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &("rM Drive", 0u32, icon.as_str(), n.title.as_str(), n.body.as_str(), actions, hints, -1i32),
            )
            .await;
        if let Err(e) = result {
            log::debug!("Notification not shown: {e}");
        }
    }
}

pub struct Desktop {
    registered: Arc<AtomicBool>,
    tried: Arc<Notify>,
    tray: bool,
}

impl Desktop {
    /// Start the tray icon and notifications, as asked.
    pub async fn start(app: Arc<App>, tray: bool, notifications: bool) -> Desktop {
        let dir = icon_dir();
        let registered = Arc::new(AtomicBool::new(false));
        let tried = Arc::new(Notify::new());
        if notifications {
            let (tx, rx) = mpsc::unbounded_channel();
            status().set_notifier(Some(tx));
            tokio::spawn(send_notifications(rx, dir.join("rmdrive.svg").display().to_string()));
        }
        let mut shown = false;
        if tray {
            let t = RmTray { app, icon_dir: dir.display().to_string(), registered: registered.clone(), tried: tried.clone() };
            // Keep the icon ready for a tray that appears later (GNOME extension, panel restart)
            match t.assume_sni_available(true).spawn().await {
                Ok(handle) => {
                    shown = true;
                    // Redraw on every status change, at most five times a second
                    tokio::spawn(async move {
                        let mut changes = status().subscribe();
                        while changes.changed().await.is_ok() {
                            if handle.update(|_| {}).await.is_none() {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(200)).await;
                        }
                    });
                }
                Err(e) => {
                    log::info!("No tray icon ({e})");
                    tried.notify_waiters();
                }
            }
        }
        Desktop { registered, tried, tray: shown }
    }

    /// Whether a tray host showed the icon (waits briefly for the attempt).
    pub async fn tray_available(&self) -> bool {
        if !self.tray {
            return false;
        }
        if !self.registered.load(Ordering::SeqCst) {
            let _ = tokio::time::timeout(Duration::from_secs(5), self.tried.notified()).await;
        }
        self.registered.load(Ordering::SeqCst)
    }
}

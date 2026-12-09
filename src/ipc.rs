//! The running rM Drive on the session bus, so the settings window (a
//! separate process) can read and change its settings and start things.
//! Settings travel as JSON (see app::settings_json).

use std::sync::Arc;

use serde_json::Value;

use crate::app::App;

pub const BUS_NAME: &str = "io.github.KlimaRitter.rmdrive";
pub const OBJECT_PATH: &str = "/io/github/KlimaRitter/rmdrive";
/// Owned by an open settings window, so only one opens.
#[cfg(feature = "gui")]
pub const WINDOW_BUS_NAME: &str = "io.github.KlimaRitter.rmdrive.Settings";

struct SettingsService {
    app: Arc<App>,
}

#[zbus::interface(name = "io.github.KlimaRitter.rmdrive.Settings")]
impl SettingsService {
    /// The settings and status, as JSON.
    async fn get(&self) -> String {
        self.app.current_settings().to_string()
    }

    /// Save and apply changes (a JSON object); returns the settings.
    async fn save(&self, changes: &str) -> zbus::fdo::Result<String> {
        let changes: Value = serde_json::from_str(changes)
            .map_err(|e| zbus::fdo::Error::InvalidArgs(e.to_string()))?;
        if !changes.is_object() {
            return Err(zbus::fdo::Error::InvalidArgs("Send a JSON object".into()));
        }
        self.app
            .apply_settings(&changes)
            .await
            .map(|v| v.to_string())
            .map_err(zbus::fdo::Error::Failed)
    }

    async fn sync_now(&self) {
        let app = self.app.clone();
        tokio::spawn(async move { app.fs.refresh().await });
    }

    async fn back_up_now(&self) {
        let app = self.app.clone();
        tokio::spawn(async move {
            app.back_up_now(false).await;
        });
    }

    async fn check_for_updates(&self) {
        let app = self.app.clone();
        tokio::spawn(async move {
            app.check_updates_now(true).await;
        });
    }

    async fn install_update(&self) {
        let app = self.app.clone();
        tokio::spawn(async move { app.install_update().await });
    }

    /// Documents opened lately, newest first, as JSON; those whose last
    /// open failed have an "error".
    async fn recent(&self) -> String {
        crate::report::recent_json().to_string()
    }

    /// A report on a document (its id, or a path in the folder), as JSON:
    /// id, name, title, details and log, with the name left out, and
    /// local_name, the name for showing on this computer.
    async fn report(&self, target: &str) -> zbus::fdo::Result<String> {
        let item = self.app.find_document(target).await.map_err(zbus::fdo::Error::Failed)?;
        let report = crate::report::build(&self.app.tree, &item, self.app.fs.mode()).await;
        let mut v = report.to_json();
        v["local_name"] = serde_json::json!(item.name());
        Ok(v.to_string())
    }

    /// Save a document's files for attaching to a report, without its name
    /// and other details; returns the folder.
    async fn save_report_files(&self, id: &str) -> zbus::fdo::Result<String> {
        let item = self.app.find_document(id).await.map_err(zbus::fdo::Error::Failed)?;
        crate::report::save_files(&self.app.tree, &item)
            .await
            .map(|p| p.display().to_string())
            .map_err(zbus::fdo::Error::Failed)
    }

    /// Log out; the caller has already asked the user.
    async fn logout(&self) {
        let app = self.app.clone();
        tokio::spawn(async move { app.logout_confirmed().await });
    }
}

/// What an open app window offers on the bus: showing the report page for
/// a document.  Owning its name keeps it to one window.
#[cfg(feature = "gui")]
pub struct Window {
    /// Asks the window to show the report page for a document, or with an
    /// empty target only to come to the front
    pub show_report: std::sync::mpsc::Sender<String>,
}

#[cfg(feature = "gui")]
#[zbus::interface(name = "io.github.KlimaRitter.rmdrive.SettingsWindow")]
impl Window {
    #[zbus(property)]
    fn open(&self) -> bool {
        true
    }

    /// Show the report page for a document (its id, or a path in the folder).
    fn show_report(&self, target: &str) {
        let _ = self.show_report.send(target.to_string());
    }

    /// Bring the window to the front: rM Drive's "Settings…" was chosen
    /// while it is open already.
    ///
    /// Answers only once the window's event loop has run, so a window that
    /// has stopped (or hangs) can be told apart from one that is open.
    async fn present(&self) -> zbus::fdo::Result<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        slint::invoke_from_event_loop(move || {
            let _ = tx.send(());
        })
        .map_err(|e| zbus::fdo::Error::Failed(format!("The window has closed: {e}")))?;
        match tokio::time::timeout(std::time::Duration::from_secs(1), rx).await {
            Ok(Ok(())) => {}
            _ => return Err(zbus::fdo::Error::Failed("The window doesn't respond".into())),
        }
        self.show_report
            .send(String::new())
            .map_err(|_| zbus::fdo::Error::Failed("The window has closed".into()))
    }

    /// Close the window, as rM Drive is quitting from its tray menu.
    fn close(&self) {
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    }
}

#[cfg(feature = "gui")]
#[zbus::proxy(
    interface = "io.github.KlimaRitter.rmdrive.SettingsWindow",
    default_service = "io.github.KlimaRitter.rmdrive.Settings",
    default_path = "/io/github/KlimaRitter/rmdrive",
    gen_blocking = false
)]
pub trait WindowRemote {
    fn show_report(&self, target: &str) -> zbus::Result<()>;
    fn present(&self) -> zbus::Result<()>;
    fn close(&self) -> zbus::Result<()>;
}

/// Close the app window, if one is open.  Gives up after a second, so a
/// window that doesn't answer can't hold up quitting.
#[cfg(feature = "gui")]
pub async fn close_window() {
    let close = async {
        let conn = zbus::Connection::session().await?;
        WindowRemoteProxy::new(&conn).await?.close().await
    };
    match tokio::time::timeout(std::time::Duration::from_secs(1), close).await {
        Ok(Ok(())) => log::debug!("Closed the app window"),
        // No window open (or one from before it could be closed)
        Ok(Err(e)) => log::debug!("No app window closed: {e}"),
        Err(_) => log::debug!("The app window didn't answer in time"),
    }
}

/// Offer the settings on the session bus.  Keep the connection to keep
/// offering them; None if there is no session bus or another rM Drive has
/// the name.
pub async fn serve(app: Arc<App>) -> Option<zbus::Connection> {
    let built = async {
        zbus::connection::Builder::session()?
            .name(BUS_NAME)?
            .serve_at(OBJECT_PATH, SettingsService { app })?
            .build()
            .await
    };
    match built.await {
        Ok(conn) => Some(conn),
        Err(e) => {
            log::info!("Settings not offered on the session bus ({e})");
            None
        }
    }
}

#[cfg(feature = "gui")]
#[zbus::proxy(
    interface = "io.github.KlimaRitter.rmdrive.Settings",
    default_service = "io.github.KlimaRitter.rmdrive",
    default_path = "/io/github/KlimaRitter/rmdrive",
    gen_blocking = false
)]
pub trait Settings {
    fn get(&self) -> zbus::Result<String>;
    fn save(&self, changes: &str) -> zbus::Result<String>;
    fn sync_now(&self) -> zbus::Result<()>;
    fn back_up_now(&self) -> zbus::Result<()>;
    fn check_for_updates(&self) -> zbus::Result<()>;
    fn install_update(&self) -> zbus::Result<()>;
    fn recent(&self) -> zbus::Result<String>;
    fn report(&self, target: &str) -> zbus::Result<String>;
    fn save_report_files(&self, id: &str) -> zbus::Result<String>;
    fn logout(&self) -> zbus::Result<()>;
}

/// Whether an rM Drive is running and offering its settings.
#[cfg(feature = "gui")]
pub async fn running(conn: &zbus::Connection) -> bool {
    match zbus::fdo::DBusProxy::new(conn).await {
        Ok(dbus) => dbus
            .name_has_owner(BUS_NAME.try_into().expect("valid name"))
            .await
            .unwrap_or(false),
        Err(_) => false,
    }
}

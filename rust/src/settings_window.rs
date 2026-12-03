//! The settings window (rmdrive --settings), a native window drawn with
//! Slint.  It talks to the running rM Drive over the session bus (see
//! ipc.rs), so changes apply straight away; when rM Drive isn't running it
//! edits the config file, and changes apply at the next start.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};

use crate::app::{self, MODES, REFRESH_CHOICES};
use crate::ipc::{self, SettingsProxy};
use crate::{config, dialogs, migrate, paths, service};

slint::include_modules!();

const APP_ID: &str = "rmdrive-settings";
const TEMPLATE_CHOICES: [(f64, &str); 5] = [
    (0.0, "Hidden"),
    (0.15, "Faint"),
    (0.3, "Light"),
    (0.5, "Medium"),
    (1.0, "As on the tablet"),
];
const CACHE_CHOICES: [(i64, &str); 6] = [
    (256, "256 MB"),
    (512, "512 MB"),
    (1024, "1 GB"),
    (2048, "2 GB"),
    (5120, "5 GB"),
    (10240, "10 GB"),
];
const POLL: Duration = Duration::from_secs(2);

/// The values behind the entries of a drop-down list, which may hold one
/// extra entry for a value set in the config file by hand.
#[derive(Default)]
struct Choices {
    refresh: Vec<i64>,
    template: Vec<f64>,
    cache: Vec<i64>,
}

struct Shared {
    rt: tokio::runtime::Handle,
    conn: Option<zbus::Connection>,
    /// The folder rM Drive mounts when it isn't running (from the config)
    mountpoint: PathBuf,
    choices: RefCell<Choices>,
    running: RefCell<Option<bool>>,
    notice_timer: slint::Timer,
}

thread_local! {
    /// The window's state, for code on the window's thread
    static SHARED: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

fn current() -> Rc<Shared> {
    SHARED.with(|s| s.borrow().clone().expect("the settings window is open"))
}

pub fn run() -> i32 {
    match std::panic::catch_unwind(run_window) {
        Ok(code) => code,
        Err(_) => {
            eprintln!("Could not open the settings window.");
            eprintln!(
                "The settings are also in {}",
                paths::config_file().display()
            );
            1
        }
    }
}

fn run_window() -> i32 {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Could not start: {e}");
            return 1;
        }
    };
    // Owning the window's bus name keeps it to one window: if another has
    // it, that window is open already
    let conn = rt.block_on(async {
        let conn = match zbus::connection::Builder::session()
            .and_then(|b| b.serve_at(ipc::OBJECT_PATH, ipc::Window))
        {
            Ok(builder) => builder.build().await,
            Err(e) => Err(e),
        };
        let conn = match conn {
            Ok(c) => c,
            Err(e) => {
                log::warn!("No session bus ({e}); settings are only saved to the config file");
                return Ok(None);
            }
        };
        let flags = zbus::fdo::RequestNameFlags::DoNotQueue.into();
        match conn
            .request_name_with_flags(ipc::WINDOW_BUS_NAME, flags)
            .await
        {
            Ok(zbus::fdo::RequestNameReply::PrimaryOwner)
            | Ok(zbus::fdo::RequestNameReply::AlreadyOwner) => Ok(Some(conn)),
            Ok(_) | Err(zbus::Error::NameTaken) => Err(()),
            Err(e) => {
                log::debug!("Could not own {}: {e}", ipc::WINDOW_BUS_NAME);
                Ok(Some(conn))
            }
        }
    });
    let Ok(conn) = conn else {
        eprintln!("The rM Drive settings are open already.");
        return 0;
    };

    let _ = slint::set_xdg_app_id(APP_ID);
    let ui = match SettingsWindow::new() {
        Ok(ui) => ui,
        Err(e) => {
            eprintln!("Could not open the settings window: {e}");
            eprintln!(
                "The settings are also in {}",
                paths::config_file().display()
            );
            return 1;
        }
    };
    let settings = config::load();
    let mountpoint = paths::expand_user(if settings.mountpoint.is_empty() {
        migrate::NEW_MOUNTPOINT
    } else {
        &settings.mountpoint
    });
    let shared = Rc::new(Shared {
        rt: rt.handle().clone(),
        conn,
        mountpoint,
        choices: RefCell::default(),
        running: RefCell::new(None),
        notice_timer: slint::Timer::default(),
    });
    SHARED.with(|s| *s.borrow_mut() = Some(shared.clone()));

    ui.set_app_icon(app_icon());
    ui.set_modes(ModelRc::new(VecModel::from(
        MODES
            .iter()
            .map(|(v, l, t)| ModeChoice {
                value: (*v).into(),
                label: (*l).into(),
                text: (*t).into(),
            })
            .collect::<Vec<_>>(),
    )));
    // Show what the config file says straight away, then ask rM Drive
    let offline = app::settings_json(&shared.mountpoint, settings.backup_auto);
    show(&ui, &shared, &offline, true);
    connect_callbacks(&ui, &shared);
    refresh(&ui, &shared, true);
    let poll = slint::Timer::default();
    {
        let (weak, shared) = (ui.as_weak(), shared.clone());
        poll.start(slint::TimerMode::Repeated, POLL, move || {
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &shared, false);
            }
        });
    }
    let result = ui.run();
    drop(poll);
    drop(ui);
    rt.shutdown_timeout(Duration::from_millis(500));
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Could not open the settings window: {e}");
            eprintln!(
                "The settings are also in {}",
                paths::config_file().display()
            );
            1
        }
    }
}

/// The app icon, drawn from its SVG.
fn app_icon() -> slint::Image {
    const SIZE: u32 = 128;
    let data = include_bytes!("../../rmdrive/icons/rmdrive.svg");
    let drawn = (|| {
        let tree = resvg::usvg::Tree::from_data(data, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(SIZE, SIZE)?;
        let scale = SIZE as f32 / tree.size().width().max(tree.size().height());
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        Some(pixmap)
    })();
    match drawn {
        Some(pixmap) => {
            let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                pixmap.data(),
                SIZE,
                SIZE,
            );
            slint::Image::from_rgba8_premultiplied(buffer)
        }
        None => slint::Image::default(),
    }
}

/// Put the settings (as JSON) into the window.  `all` also sets what the
/// user can change; otherwise only the status is updated, so a poll never
/// undoes something they are doing.
fn show(ui: &SettingsWindow, shared: &Shared, v: &Value, all: bool) {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let b = |k: &str| v[k].as_bool().unwrap_or(false);
    let running = b("running");
    ui.set_running(running);
    ui.set_version(s("version").into());
    ui.set_mountpoint(s("mountpoint").into());
    ui.set_last_backup(s("last_backup").into());
    ui.set_backing_up(b("backing_up"));
    ui.set_update_available(b("update_available"));
    ui.set_can_update(b("can_update"));
    if running {
        ui.set_status_text(s("status_text").into());
        ui.set_status_state(s("status_state").into());
    } else {
        ui.set_status_text("Not running".into());
        ui.set_status_state("off".into());
    }
    if !all {
        return;
    }
    ui.set_mode(s("mode").into());
    ui.set_backup_auto(b("backup_auto"));
    ui.set_backup_folder(s("backup_folder").into());
    ui.set_autostart(b("autostart"));
    ui.set_autostart_available(b("autostart_available"));
    ui.set_check_updates(b("check_updates"));

    let mut choices = shared.choices.borrow_mut();
    // Refresh interval
    let refresh = v["refresh_seconds"].as_i64().unwrap_or(60);
    let refresh = if refresh <= 0 { 0 } else { refresh.max(30) };
    let mut labels: Vec<SharedString> = REFRESH_CHOICES.iter().map(|(_, l)| (*l).into()).collect();
    choices.refresh = REFRESH_CHOICES.iter().map(|(s, _)| *s).collect();
    if !choices.refresh.contains(&refresh) {
        let at = choices.refresh.len() - 1;
        labels.insert(at, format!("Every {refresh} seconds").into());
        choices.refresh.insert(at, refresh);
    }
    let index = choices
        .refresh
        .iter()
        .position(|s| *s == refresh)
        .unwrap_or(0);
    set_list(ui, SettingsWindow::set_refresh_labels, labels);
    ui.set_refresh_index(index as i32);

    // Template lines
    let alpha = v["template_alpha"].as_f64().unwrap_or(0.3);
    let mut labels: Vec<SharedString> = TEMPLATE_CHOICES.iter().map(|(_, l)| (*l).into()).collect();
    choices.template = TEMPLATE_CHOICES.iter().map(|(a, _)| *a).collect();
    let index = match choices
        .template
        .iter()
        .position(|a| (a - alpha).abs() < 0.005)
    {
        Some(i) => i,
        None => {
            let at = choices
                .template
                .iter()
                .position(|a| *a > alpha)
                .unwrap_or(choices.template.len());
            labels.insert(at, format!("{} %", (alpha * 100.0).round()).into());
            choices.template.insert(at, alpha);
            at
        }
    };
    set_list(ui, SettingsWindow::set_template_labels, labels);
    ui.set_template_index(index as i32);

    // Cache size
    let mb = v["cache_mb"].as_i64().unwrap_or(1024);
    let mut labels: Vec<SharedString> = CACHE_CHOICES.iter().map(|(_, l)| (*l).into()).collect();
    choices.cache = CACHE_CHOICES.iter().map(|(m, _)| *m).collect();
    let index = match choices.cache.iter().position(|m| *m == mb) {
        Some(i) => i,
        None => {
            let at = choices
                .cache
                .iter()
                .position(|m| *m > mb)
                .unwrap_or(choices.cache.len());
            labels.insert(
                at,
                if mb == 0 {
                    "Nothing".into()
                } else {
                    format!("{mb} MB").into()
                },
            );
            choices.cache.insert(at, mb);
            at
        }
    };
    set_list(ui, SettingsWindow::set_cache_labels, labels);
    ui.set_cache_index(index as i32);
}

fn set_list(
    ui: &SettingsWindow,
    set: fn(&SettingsWindow, ModelRc<SharedString>),
    labels: Vec<SharedString>,
) {
    set(ui, ModelRc::new(VecModel::from(labels)));
}

/// The settings from rM Drive if it's running, or else the config file.
async fn fetch(conn: Option<zbus::Connection>, mountpoint: PathBuf) -> Value {
    if let Some(conn) = &conn {
        if ipc::running(conn).await {
            if let Ok(proxy) = SettingsProxy::new(conn).await {
                if let Ok(Ok(v)) = proxy.get().await.map(|t| serde_json::from_str::<Value>(&t)) {
                    return v;
                }
            }
        }
    }
    app::settings_json(&mountpoint, config::load().backup_auto)
}

/// Save changes through rM Drive if it's running, or else to the config file.
async fn save(
    conn: Option<zbus::Connection>,
    mountpoint: PathBuf,
    changes: Value,
) -> Result<Value, String> {
    if let Some(conn) = &conn {
        if ipc::running(conn).await {
            let proxy = SettingsProxy::new(conn).await.map_err(|e| e.to_string())?;
            let text = proxy
                .save(&changes.to_string())
                .await
                .map_err(|e| match e {
                    zbus::Error::MethodError(_, Some(text), _) => text,
                    e => e.to_string(),
                })?;
            return serde_json::from_str(&text).map_err(|e| e.to_string());
        }
    }
    app::save_settings(&changes, &mountpoint, None).await?;
    Ok(app::settings_json(&mountpoint, config::load().backup_auto))
}

fn refresh(ui: &SettingsWindow, shared: &Rc<Shared>, all: bool) {
    let weak = ui.as_weak();
    let (conn, mp) = (shared.conn.clone(), shared.mountpoint.clone());
    shared.rt.spawn(async move {
        let v = fetch(conn, mp).await;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let shared2 = current();
            // When rM Drive starts or stops, show everything afresh
            let running = v["running"].as_bool().unwrap_or(false);
            let changed = shared2.running.replace(Some(running)) != Some(running);
            show(&ui, &shared2, &v, all || changed);
        });
    });
}

/// Save one change, then show the result (or the problem).
fn change(ui: &SettingsWindow, shared: &Rc<Shared>, changes: Value) {
    let weak = ui.as_weak();
    let (conn, mp) = (shared.conn.clone(), shared.mountpoint.clone());
    shared.rt.spawn(async move {
        let result = save(conn, mp, changes).await;
        let _ = weak.upgrade_in_event_loop(move |ui| match (result, current()) {
            (Ok(v), shared2) => {
                ui.set_error_text("".into());
                show(&ui, &shared2, &v, true);
                notice(&ui, &shared2, "Saved");
            }
            (Err(e), shared2) => {
                ui.set_error_text(e.into());
                refresh(&ui, &shared2, true);
            }
        });
    });
}

/// A short note at the bottom of the window.
fn notice(ui: &SettingsWindow, shared: &Shared, text: &str) {
    ui.set_notice_text(text.into());
    let weak = ui.as_weak();
    shared.notice_timer.start(
        slint::TimerMode::SingleShot,
        Duration::from_millis(1600),
        move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_notice_text("".into());
            }
        },
    );
}

/// Ask the running rM Drive to do something.
fn ask_running<F, Fut>(ui: &SettingsWindow, shared: &Rc<Shared>, what: F, note: &'static str)
where
    F: FnOnce(SettingsProxy<'static>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = zbus::Result<()>> + Send,
{
    let Some(conn) = shared.conn.clone() else {
        return;
    };
    let weak = ui.as_weak();
    shared.rt.spawn(async move {
        let result = async {
            let proxy = SettingsProxy::new(&conn).await?;
            what(proxy).await
        }
        .await;
        let _ = weak.upgrade_in_event_loop(move |ui| match (result, current()) {
            (Ok(()), shared2) => {
                if !note.is_empty() {
                    notice(&ui, &shared2, note);
                }
                refresh(&ui, &shared2, false);
            }
            (Err(e), _) => ui.set_error_text(format!("rM Drive didn't answer: {e}").into()),
        });
    });
}

fn on<F: Fn(&SettingsWindow, &Rc<Shared>) + 'static>(
    weak: &Weak<SettingsWindow>,
    shared: &Rc<Shared>,
    f: F,
) -> impl Fn() + 'static {
    let (weak, shared) = (weak.clone(), shared.clone());
    move || {
        if let Some(ui) = weak.upgrade() {
            f(&ui, &shared)
        }
    }
}

fn connect_callbacks(ui: &SettingsWindow, shared: &Rc<Shared>) {
    let weak = ui.as_weak();

    ui.on_set_mode({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |mode| {
            if let Some(ui) = weak.upgrade() {
                change(&ui, &shared, json!({ "mode": mode.as_str() }));
            }
        }
    });
    ui.on_set_refresh({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let seconds = shared.choices.borrow().refresh.get(i as usize).copied();
            if let Some(seconds) = seconds {
                change(&ui, &shared, json!({ "refresh_seconds": seconds }));
            }
        }
    });
    ui.on_set_template({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let alpha = shared.choices.borrow().template.get(i as usize).copied();
            if let Some(alpha) = alpha {
                change(&ui, &shared, json!({ "template_alpha": alpha }));
            }
        }
    });
    ui.on_set_cache({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let mb = shared.choices.borrow().cache.get(i as usize).copied();
            if let Some(mb) = mb {
                change(&ui, &shared, json!({ "cache_mb": mb }));
            }
        }
    });
    let toggle = |key: &'static str| {
        let (weak, shared) = (weak.clone(), shared.clone());
        move |on: bool| {
            if let Some(ui) = weak.upgrade() {
                change(&ui, &shared, json!({ key: on }));
            }
        }
    };
    ui.on_set_backup_auto(toggle("backup_auto"));
    ui.on_set_autostart(toggle("autostart"));
    ui.on_set_check_updates(toggle("check_updates"));
    ui.on_set_backup_folder({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |folder| {
            let Some(ui) = weak.upgrade() else { return };
            let folder = folder.trim().to_string();
            if folder.is_empty() {
                ui.set_error_text("Choose a folder for the backups.".into());
                return;
            }
            change(&ui, &shared, json!({ "backup_folder": folder }));
        }
    });
    ui.on_choose_backup_folder(on(&weak, shared, |ui, shared| {
        let start = ui.get_backup_folder().to_string();
        let (weak, conn) = (ui.as_weak(), shared.conn.clone());
        shared.rt.spawn(async move {
            let folder = choose_folder(conn.as_ref(), "Where should backups go?", &start).await;
            if let Some(folder) = folder {
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let shared2 = current();
                    ui.set_backup_folder(folder.clone().into());
                    change(&ui, &shared2, json!({ "backup_folder": folder }));
                });
            }
        });
    }));
    ui.on_open_folder(on(&weak, shared, |ui, shared| {
        let folder = PathBuf::from(ui.get_mountpoint().as_str());
        shared.rt.spawn(crate::desktop::show_folder(folder, None));
    }));
    ui.on_open_backup_folder(on(&weak, shared, |ui, shared| {
        let folder = PathBuf::from(ui.get_backup_folder().as_str());
        if let Err(e) = std::fs::create_dir_all(&folder) {
            ui.set_error_text(format!("Could not open the backup folder: {e}").into());
            return;
        }
        shared.rt.spawn(crate::desktop::show_folder(folder, None));
    }));
    ui.on_sync_now(on(&weak, shared, |ui, shared| {
        ask_running(ui, shared, |p| async move { p.sync_now().await }, "Syncing")
    }));
    ui.on_back_up_now(on(&weak, shared, |ui, shared| {
        ui.set_backing_up(true);
        ask_running(ui, shared, |p| async move { p.back_up_now().await }, "")
    }));
    ui.on_check_for_updates(on(&weak, shared, |ui, shared| {
        ask_running(
            ui,
            shared,
            |p| async move { p.check_for_updates().await },
            "Checking for updates",
        )
    }));
    ui.on_install_update(on(&weak, shared, |ui, shared| {
        ask_running(
            ui,
            shared,
            |p| async move { p.install_update().await },
            "Updating",
        )
    }));
    ui.on_logout(on(&weak, shared, |ui, shared| {
        if ui.get_running() {
            ask_running(
                ui,
                shared,
                |p| async move { p.logout().await },
                "Logging out",
            )
        } else {
            // The same as rmdrive --logout
            let status = std::env::current_exe()
                .and_then(|exe| std::process::Command::new(exe).arg("--logout").status());
            match status {
                Ok(s) if s.success() => notice(ui, shared, "Logged out"),
                Ok(_) => ui.set_error_text(
                    "Could not log out. Try rmdrive --logout in a terminal.".into(),
                ),
                Err(e) => ui.set_error_text(format!("Could not log out: {e}").into()),
            }
        }
    }));
    ui.on_start_rmdrive(on(&weak, shared, |ui, shared| match start_rmdrive() {
        Ok(()) => notice(ui, shared, "Starting rM Drive"),
        Err(e) => ui.set_error_text(format!("Could not start rM Drive: {e}").into()),
    }));
    ui.on_open_url(|url| dialogs::open_path(url.as_str(), None));
    ui.on_dismiss_error(on(&weak, shared, |ui, _| ui.set_error_text("".into())));
}

/// Start rM Drive in the background: through its service if it has one.
fn start_rmdrive() -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    if service::is_enabled() {
        Command::new("systemctl")
            .args(["--user", "start", service::UNIT_NAME])
            .spawn()?;
        return Ok(());
    }
    let mut child = Command::new(std::env::current_exe()?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Let the user pick a folder: through the desktop's own dialog (the file
/// chooser portal), or else zenity or kdialog.
async fn choose_folder(
    conn: Option<&zbus::Connection>,
    title: &str,
    start: &str,
) -> Option<String> {
    if let Some(conn) = conn {
        match portal_choose_folder(conn, title, start).await {
            Ok(folder) => return folder,
            Err(e) => log::info!("No file chooser portal ({e}); trying zenity or kdialog"),
        }
    }
    let (title, start) = (title.to_string(), start.to_string());
    tokio::task::spawn_blocking(move || dialogs::choose_folder(&title, &start))
        .await
        .ok()
        .flatten()
}

async fn portal_choose_folder(
    conn: &zbus::Connection,
    title: &str,
    start: &str,
) -> zbus::Result<Option<String>> {
    use zbus::zvariant::{OwnedValue, Value as ZValue};
    let token = format!("rmdrive{}", rand::random::<u32>());
    let sender = conn
        .unique_name()
        .map(|n| n.trim_start_matches(':').replace('.', "_"))
        .unwrap_or_default();
    let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    // Listen before asking, so the answer can't be missed
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.portal.Request")?
        .member("Response")?
        .path(path.as_str())?
        .build();
    let mut answers = zbus::MessageStream::for_match_rule(rule, conn, Some(1)).await?;
    let mut options: HashMap<&str, ZValue> = HashMap::new();
    options.insert("handle_token", ZValue::from(token.as_str()));
    options.insert("directory", ZValue::from(true));
    options.insert("modal", ZValue::from(true));
    let mut folder_bytes = start.as_bytes().to_vec();
    folder_bytes.push(0);
    if std::path::Path::new(start).is_dir() {
        options.insert("current_folder", ZValue::from(folder_bytes));
    }
    conn.call_method(
        Some("org.freedesktop.portal.Desktop"),
        "/org/freedesktop/portal/desktop",
        Some("org.freedesktop.portal.FileChooser"),
        "OpenFile",
        &("", title, options),
    )
    .await?;
    let Some(answer) = answers.next().await else {
        return Ok(None);
    };
    let (code, results): (u32, HashMap<String, OwnedValue>) = answer?.body().deserialize()?;
    if code != 0 {
        return Ok(None); // Cancelled
    }
    let uris: Vec<String> = match results.get("uris") {
        Some(v) => v
            .try_clone()
            .ok()
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(uris
        .first()
        .and_then(|u| u.strip_prefix("file://"))
        .map(percent_decode))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What the tray's "Settings…" runs: this program, with --settings.
pub fn open(token: Option<&str>) {
    use std::os::unix::process::CommandExt;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--settings")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    if let Some(t) = token {
        cmd.env("XDG_ACTIVATION_TOKEN", t)
            .env("DESKTOP_STARTUP_ID", t);
    }
    match cmd.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => log::warn!("Could not open the settings: {e}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn decodes_file_uris() {
        assert_eq!(super::percent_decode("/home/a%20b/%C3%BC"), "/home/a b/ü");
        assert_eq!(super::percent_decode("/x%2"), "/x%2");
    }
}

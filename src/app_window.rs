//! The rM Drive app window (rmdrive --app), drawn with Slint: the
//! first-start setup (including the one-time code), then pages for
//! everything rM Drive does.  It talks to the running rM Drive over the
//! session bus (see ipc.rs), so changes apply straight away; when rM Drive
//! isn't running it edits the config file, and changes apply at the next
//! start.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};

use crate::app::{self, MODES, REFRESH_CHOICES};
use crate::ipc::{self, SettingsProxy, WindowRemoteProxy};
use crate::report::Report;
use crate::{config, dialogs, paths, service};

slint::include_modules!();

/// The window's app id on Wayland: the name of its .desktop file, so the
/// desktop shows the right name and icon for it.
const APP_ID: &str = "rmdrive";
const TEMPLATE_CHOICES: [(f64, &str); 5] =
    [(0.0, "Hidden"), (0.15, "Faint"), (0.3, "Light"), (0.5, "Medium"), (1.0, "As on the tablet")];
const CACHE_CHOICES: [(i64, &str); 6] =
    [(256, "256 MB"), (512, "512 MB"), (1024, "1 GB"), (2048, "2 GB"), (5120, "5 GB"), (10240, "10 GB")];
const POLL: Duration = Duration::from_secs(2);
/// While rM Drive starts, look more often, so "Starting…" goes away as
/// soon as it's up (it usually takes well under a second)
const POLL_STARTING: Duration = Duration::from_millis(250);
/// How long "Starting…" shows before the window says rM Drive didn't start
const START_TIMEOUT: Duration = Duration::from_secs(30);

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
    started_at: RefCell<Option<std::time::Instant>>,
    notice_timer: slint::Timer,
    /// The report being written: (it, the document's name)
    report: RefCell<Option<(Report, String)>>,
    report_folder: RefCell<Option<PathBuf>>,
    /// Counts reports asked for, so a late answer to an earlier one is dropped
    report_seq: RefCell<u64>,
}

thread_local! {
    /// The window's state, for code on the window's thread
    static SHARED: RefCell<Option<Rc<Shared>>> = const { RefCell::new(None) };
}

fn current() -> Rc<Shared> {
    SHARED.with(|s| s.borrow().clone().expect("the window is open"))
}

fn ctl(ui: &AppWindow) -> Ctl<'_> {
    ui.global::<Ctl>()
}

pub fn run() -> i32 {
    run_report(None)
}

/// Open the window; with a document (id or path in the folder), on the
/// page that reports it.
pub fn run_report(report: Option<String>) -> i32 {
    match std::panic::catch_unwind(move || run_window(report)) {
        Ok(code) => code,
        Err(_) => {
            eprintln!("Could not open the rM Drive window.");
            eprintln!("The settings are also in {}", paths::config_file().display());
            1
        }
    }
}

fn run_window(report: Option<String>) -> i32 {
    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Could not start: {e}");
            return 1;
        }
    };
    // Owning the window's bus name keeps it to one window: if another has
    // it, that window is open already
    let (show_report, report_requests) = std::sync::mpsc::channel::<String>();
    let conn = rt.block_on(async {
        let window = ipc::Window { show_report };
        let conn = match zbus::connection::Builder::session().and_then(|b| b.serve_at(ipc::OBJECT_PATH, window)) {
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
        for attempt in 0..2 {
            match conn.request_name_with_flags(ipc::WINDOW_BUS_NAME, flags).await {
                Ok(zbus::fdo::RequestNameReply::PrimaryOwner) | Ok(zbus::fdo::RequestNameReply::AlreadyOwner) => {
                    return Ok(Some(conn));
                }
                Ok(_) | Err(zbus::Error::NameTaken) => {}
                Err(e) => {
                    log::debug!("Could not own {}: {e}", ipc::WINDOW_BUS_NAME);
                    return Ok(Some(conn));
                }
            }
            // Another window has the name: it shows itself (or the report)
            match ask_open_window(&conn, report.as_deref()).await {
                Ok(()) => return Err(0),
                Err(e) if attempt == 0 => {
                    // It doesn't answer, so it can't be used: one that
                    // hangs would otherwise keep rM Drive from ever opening
                    eprintln!("An rM Drive window is open but doesn't answer ({e}); replacing it.");
                    end_stale_window(&conn).await;
                }
                Err(e) => {
                    eprintln!("rM Drive is open already, but didn't answer: {e}");
                    return Err(1);
                }
            }
        }
        Err(1)
    });
    let conn = match conn {
        Ok(conn) => conn,
        Err(code) => return code,
    };

    crate::decorations::select_backend();
    let ui = match AppWindow::new() {
        Ok(ui) => ui,
        Err(e) => {
            eprintln!("Could not open the rM Drive window: {e}");
            eprintln!("The settings are also in {}", paths::config_file().display());
            return 1;
        }
    };
    // Only works once Slint's backend exists, which AppWindow::new() sets
    // up, and before the window is shown.  Called earlier, it fails quietly
    // and the dock shows a generic icon instead of rM Drive's.
    if let Err(e) = slint::set_xdg_app_id(APP_ID) {
        eprintln!("Could not set the window's app id: {e}");
    }
    let settings = config::load();
    let mountpoint = paths::expand_user(if settings.mountpoint.is_empty() {
        paths::DEFAULT_MOUNTPOINT
    } else {
        &settings.mountpoint
    });
    let shared = Rc::new(Shared {
        rt: rt.handle().clone(),
        conn,
        mountpoint,
        choices: RefCell::default(),
        running: RefCell::new(None),
        started_at: RefCell::new(None),
        notice_timer: slint::Timer::default(),
        report: RefCell::new(None),
        report_folder: RefCell::new(None),
        report_seq: RefCell::new(0),
    });
    SHARED.with(|s| *s.borrow_mut() = Some(shared.clone()));

    let c = ctl(&ui);
    c.set_app_icon(app_icon());
    c.set_modes(ModelRc::new(VecModel::from(
        MODES
            .iter()
            .map(|(v, l, t)| ModeChoice { value: (*v).into(), label: (*l).into(), text: (*t).into() })
            .collect::<Vec<_>>(),
    )));
    // Show what the config file says straight away, then ask rM Drive
    let offline = app::settings_json(&shared.mountpoint, settings.backup_auto);
    show(&ui, &shared, &offline, true);
    // Setup until it has been gone through once, or without a login
    let logged_in = offline["logged_in"].as_bool().unwrap_or(false);
    c.set_setup(!logged_in || !settings.welcome_shown);
    c.set_setup_step(if settings.welcome_shown && !logged_in { 1 } else { 0 });
    connect_callbacks(&ui, &shared);

    // Opening the app starts rM Drive, if it can (it needs a login)
    let running = rt.block_on(async {
        match &shared.conn {
            Some(conn) => ipc::running(conn).await,
            None => false,
        }
    });
    if !running && logged_in {
        start(&ui, &shared);
    }
    refresh(&ui, &shared, true);
    if let Some(target) = report {
        if logged_in {
            c.set_setup(false);
            show_report_for(&ui, &shared, target);
        }
    }
    // Reports asked for by a notification or `rmdrive --report` while open
    let report_poll = slint::Timer::default();
    {
        let (weak, shared) = (ui.as_weak(), shared.clone());
        report_poll.start(slint::TimerMode::Repeated, Duration::from_millis(300), move || {
            while let Ok(target) = report_requests.try_recv() {
                if let Some(ui) = weak.upgrade() {
                    if !target.is_empty() {
                        ctl(&ui).set_setup(false);
                        show_report_for(&ui, &shared, target);
                    }
                    bring_to_front(&ui);
                }
            }
        });
    }
    let poll = slint::Timer::default();
    {
        let (weak, shared) = (ui.as_weak(), shared.clone());
        let last = std::cell::Cell::new(std::time::Instant::now());
        poll.start(slint::TimerMode::Repeated, POLL_STARTING, move || {
            let starting = shared.started_at.borrow().is_some_and(|t| t.elapsed() < START_TIMEOUT);
            if !starting && last.get().elapsed() < POLL {
                return;
            }
            last.set(std::time::Instant::now());
            if let Some(ui) = weak.upgrade() {
                refresh(&ui, &shared, false);
            }
        });
    }
    let result = ui.run();
    drop(poll);
    drop(report_poll);
    drop(ui);
    rt.shutdown_timeout(Duration::from_millis(500));
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Could not open the rM Drive window: {e}");
            eprintln!("The settings are also in {}", paths::config_file().display());
            1
        }
    }
}

/// Ask the window that is open already to come to the front, or to show the
/// report page.  Gives up after two seconds.
async fn ask_open_window(conn: &zbus::Connection, report: Option<&str>) -> zbus::Result<()> {
    let ask = async {
        let window = WindowRemoteProxy::new(conn).await?;
        match report {
            Some(target) => window.show_report(target).await,
            None => window.present().await,
        }
    };
    match tokio::time::timeout(Duration::from_secs(2), ask).await {
        Ok(result) => result,
        Err(_) => Err(zbus::Error::Failure("no answer within 2 seconds".into())),
    }
}

/// End a window process that owns the window's bus name but doesn't answer.
async fn end_stale_window(conn: &zbus::Connection) {
    let pid = async {
        let dbus = zbus::fdo::DBusProxy::new(conn).await?;
        let name = zbus::names::BusName::try_from(ipc::WINDOW_BUS_NAME)?;
        dbus.get_connection_unix_process_id(name).await.map_err(zbus::Error::from)
    };
    let pid = match pid.await {
        Ok(pid) if pid > 1 && pid != std::process::id() => pid as libc::pid_t,
        Ok(_) => return,
        Err(e) => {
            log::debug!("Could not find the open window's process: {e}");
            return;
        }
    };
    // Only ever an rM Drive window: the name is ours, but check anyway
    let is_window = std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|c| c.split(|b| *b == 0).nth(1).is_some_and(|a| a == b"--app" || a == b"--settings" || a == b"--report"))
        .unwrap_or(false);
    if !is_window {
        log::debug!("The window's bus name belongs to process {pid}, which isn't an rM Drive window");
        return;
    }
    // SAFETY: kill only sends a signal
    unsafe { libc::kill(pid, libc::SIGTERM) };
    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
            return;
        }
    }
    // SAFETY: as above; a stopped or hung process ignores SIGTERM
    unsafe { libc::kill(pid, libc::SIGKILL) };
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// Show the window and ask for it to come to the front, also when it was
/// minimised or is behind others.
fn bring_to_front(ui: &AppWindow) {
    use slint::winit_030::WinitWindowAccessor;
    let _ = ui.window().show();
    ui.window().with_winit_window(|w| {
        w.set_minimized(false);
        w.focus_window();
    });
}

/// The app icon, drawn from its SVG.
fn app_icon() -> slint::Image {
    const SIZE: u32 = 128;
    let data = include_bytes!("../assets/icons/rmdrive.svg");
    let drawn = (|| {
        let tree = resvg::usvg::Tree::from_data(data, &resvg::usvg::Options::default()).ok()?;
        let mut pixmap = resvg::tiny_skia::Pixmap::new(SIZE, SIZE)?;
        let scale = SIZE as f32 / tree.size().width().max(tree.size().height());
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        Some(pixmap)
    })();
    match drawn {
        Some(pixmap) => {
            let buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(pixmap.data(), SIZE, SIZE);
            slint::Image::from_rgba8_premultiplied(buffer)
        }
        None => slint::Image::default(),
    }
}

/// Put the settings (as JSON) into the window.  `all` also sets what the
/// user can change; otherwise only the status is updated, so a poll never
/// undoes something they are doing.
fn show(ui: &AppWindow, shared: &Shared, v: &Value, all: bool) {
    let c = ctl(ui);
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let b = |k: &str| v[k].as_bool().unwrap_or(false);
    let running = b("running");
    if running {
        *shared.started_at.borrow_mut() = None;
    }
    let starting = !running && shared.started_at.borrow().is_some_and(|t| t.elapsed() < START_TIMEOUT);
    c.set_running(running);
    c.set_starting(starting);
    c.set_logged_in(b("logged_in"));
    c.set_version(s("version").into());
    c.set_mountpoint(s("mountpoint").into());
    c.set_last_backup(s("last_backup").into());
    c.set_backing_up(b("backing_up"));
    c.set_update_available(b("update_available"));
    c.set_can_update(b("can_update"));
    let recent = v["problems"].as_array().and_then(|p| p.first());
    let field = |k: &str| recent.and_then(|p| p[k].as_str()).unwrap_or("").to_string();
    c.set_recent_problem_id(field("id").into());
    c.set_recent_problem_name(field("name").into());
    if running {
        c.set_status_text(s("status_text").into());
        c.set_status_state(s("status_state").into());
    } else {
        c.set_status_text("Not running".into());
        c.set_status_state("off".into());
    }
    if !all {
        return;
    }
    c.set_mode(s("mode").into());
    c.set_backup_auto(b("backup_auto"));
    c.set_backup_folder(s("backup_folder").into());
    c.set_autostart(b("autostart"));
    c.set_autostart_available(b("autostart_available"));
    c.set_check_updates(b("check_updates"));
    c.set_show_tray(b("show_tray"));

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
    let index = choices.refresh.iter().position(|s| *s == refresh).unwrap_or(0);
    c.set_refresh_labels(ModelRc::new(VecModel::from(labels)));
    c.set_refresh_index(index as i32);

    // Template lines
    let alpha = v["template_alpha"].as_f64().unwrap_or(0.3);
    let mut labels: Vec<SharedString> = TEMPLATE_CHOICES.iter().map(|(_, l)| (*l).into()).collect();
    choices.template = TEMPLATE_CHOICES.iter().map(|(a, _)| *a).collect();
    let index = match choices.template.iter().position(|a| (a - alpha).abs() < 0.005) {
        Some(i) => i,
        None => {
            let at = choices.template.iter().position(|a| *a > alpha).unwrap_or(choices.template.len());
            labels.insert(at, format!("{} %", (alpha * 100.0).round()).into());
            choices.template.insert(at, alpha);
            at
        }
    };
    c.set_template_labels(ModelRc::new(VecModel::from(labels)));
    c.set_template_index(index as i32);

    // Cache size
    let mb = v["cache_mb"].as_i64().unwrap_or(1024);
    let mut labels: Vec<SharedString> = CACHE_CHOICES.iter().map(|(_, l)| (*l).into()).collect();
    choices.cache = CACHE_CHOICES.iter().map(|(m, _)| *m).collect();
    let index = match choices.cache.iter().position(|m| *m == mb) {
        Some(i) => i,
        None => {
            let at = choices.cache.iter().position(|m| *m > mb).unwrap_or(choices.cache.len());
            labels.insert(at, if mb == 0 { "Nothing".into() } else { format!("{mb} MB").into() });
            choices.cache.insert(at, mb);
            at
        }
    };
    c.set_cache_labels(ModelRc::new(VecModel::from(labels)));
    c.set_cache_index(index as i32);
}

/// The settings from rM Drive if it's running, or else the config file.
async fn fetch(conn: Option<zbus::Connection>, mountpoint: PathBuf) -> Value {
    if let Some(conn) = &conn {
        if ipc::running(conn).await {
            if let Ok(proxy) = SettingsProxy::new(conn).await {
                if let Ok(Ok(mut v)) = proxy.get().await.map(|t| serde_json::from_str::<Value>(&t)) {
                    // A version without these doesn't run without a login
                    if v.get("logged_in").is_none() {
                        v["logged_in"] = json!(true);
                    }
                    return v;
                }
            }
        }
    }
    app::settings_json(&mountpoint, config::load().backup_auto)
}

/// Save changes through rM Drive if it's running, or else to the config file.
async fn save(conn: Option<zbus::Connection>, mountpoint: PathBuf, changes: Value) -> Result<Value, String> {
    if let Some(conn) = &conn {
        if ipc::running(conn).await {
            let proxy = SettingsProxy::new(conn).await.map_err(|e| e.to_string())?;
            let text = proxy.save(&changes.to_string()).await.map_err(|e| match e {
                zbus::Error::MethodError(_, Some(text), _) => text,
                e => e.to_string(),
            })?;
            return serde_json::from_str(&text).map_err(|e| e.to_string());
        }
    }
    app::save_settings(&changes, &mountpoint, None).await?;
    Ok(app::settings_json(&mountpoint, config::load().backup_auto))
}

fn refresh(ui: &AppWindow, shared: &Rc<Shared>, all: bool) {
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
fn change(ui: &AppWindow, shared: &Rc<Shared>, changes: Value) {
    let weak = ui.as_weak();
    let (conn, mp) = (shared.conn.clone(), shared.mountpoint.clone());
    shared.rt.spawn(async move {
        let result = save(conn, mp, changes).await;
        let _ = weak.upgrade_in_event_loop(move |ui| match (result, current()) {
            (Ok(v), shared2) => {
                ctl(&ui).set_error_text("".into());
                show(&ui, &shared2, &v, true);
                notice(&ui, &shared2, "Saved");
            }
            (Err(e), shared2) => {
                ctl(&ui).set_error_text(e.into());
                refresh(&ui, &shared2, true);
            }
        });
    });
}

/// A short note at the bottom of the window.
fn notice(ui: &AppWindow, shared: &Shared, text: &str) {
    ctl(ui).set_notice_text(text.into());
    let weak = ui.as_weak();
    shared.notice_timer.start(slint::TimerMode::SingleShot, Duration::from_millis(1600), move || {
        if let Some(ui) = weak.upgrade() {
            ctl(&ui).set_notice_text("".into());
        }
    });
}

/// Ask the running rM Drive to do something.
fn ask_running<F, Fut>(ui: &AppWindow, shared: &Rc<Shared>, what: F, note: &'static str)
where
    F: FnOnce(SettingsProxy<'static>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = zbus::Result<()>> + Send,
{
    let Some(conn) = shared.conn.clone() else { return };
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
            (Err(e), _) => ctl(&ui).set_error_text(format!("rM Drive didn't answer: {e}").into()),
        });
    });
}

/// Start rM Drive in the background, and show that it's starting.
fn start(ui: &AppWindow, shared: &Shared) {
    match start_rmdrive() {
        Ok(()) => {
            *shared.started_at.borrow_mut() = Some(std::time::Instant::now());
            ctl(ui).set_starting(true);
        }
        Err(e) => ctl(ui).set_error_text(format!("Could not start rM Drive: {e}").into()),
    }
}

fn on<F: Fn(&AppWindow, &Rc<Shared>) + 'static>(
    weak: &Weak<AppWindow>,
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

fn connect_callbacks(ui: &AppWindow, shared: &Rc<Shared>) {
    let weak = ui.as_weak();
    let c = ctl(ui);

    c.on_set_mode({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |mode| {
            if let Some(ui) = weak.upgrade() {
                change(&ui, &shared, json!({ "mode": mode.as_str() }));
            }
        }
    });
    c.on_set_refresh({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let seconds = shared.choices.borrow().refresh.get(i as usize).copied();
            if let Some(seconds) = seconds {
                change(&ui, &shared, json!({ "refresh_seconds": seconds }));
            }
        }
    });
    c.on_set_template({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |i| {
            let Some(ui) = weak.upgrade() else { return };
            let alpha = shared.choices.borrow().template.get(i as usize).copied();
            if let Some(alpha) = alpha {
                change(&ui, &shared, json!({ "template_alpha": alpha }));
            }
        }
    });
    c.on_set_cache({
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
    c.on_set_backup_auto(toggle("backup_auto"));
    c.on_set_autostart(toggle("autostart"));
    c.on_set_check_updates(toggle("check_updates"));
    c.on_set_show_tray(toggle("show_tray"));
    c.on_set_backup_folder({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |folder| {
            let Some(ui) = weak.upgrade() else { return };
            let folder = folder.trim().to_string();
            if folder.is_empty() {
                ctl(&ui).set_error_text("Choose a folder for the backups.".into());
                return;
            }
            change(&ui, &shared, json!({ "backup_folder": folder }));
        }
    });
    c.on_choose_backup_folder(on(&weak, shared, |ui, shared| {
        let start = ctl(ui).get_backup_folder().to_string();
        let (weak, conn) = (ui.as_weak(), shared.conn.clone());
        shared.rt.spawn(async move {
            let folder = choose_folder(conn.as_ref(), "Where should backups go?", &start).await;
            if let Some(folder) = folder {
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let shared2 = current();
                    ctl(&ui).set_backup_folder(folder.clone().into());
                    change(&ui, &shared2, json!({ "backup_folder": folder }));
                });
            }
        });
    }));
    c.on_open_folder(on(&weak, shared, |ui, shared| {
        let folder = PathBuf::from(ctl(ui).get_mountpoint().as_str());
        shared.rt.spawn(crate::desktop::show_folder(folder, None));
    }));
    c.on_open_backup_folder(on(&weak, shared, |ui, shared| {
        let folder = PathBuf::from(ctl(ui).get_backup_folder().as_str());
        if let Err(e) = std::fs::create_dir_all(&folder) {
            ctl(ui).set_error_text(format!("Could not open the backup folder: {e}").into());
            return;
        }
        shared.rt.spawn(crate::desktop::show_folder(folder, None));
    }));
    c.on_sync_now(on(&weak, shared, |ui, shared| {
        ask_running(ui, shared, |p| async move { p.sync_now().await }, "Syncing")
    }));
    c.on_back_up_now(on(&weak, shared, |ui, shared| {
        ctl(ui).set_backing_up(true);
        ask_running(ui, shared, |p| async move { p.back_up_now().await }, "")
    }));
    c.on_check_for_updates(on(&weak, shared, |ui, shared| {
        ask_running(ui, shared, |p| async move { p.check_for_updates().await }, "Checking for updates")
    }));
    c.on_install_update(on(&weak, shared, |ui, shared| {
        ask_running(ui, shared, |p| async move { p.install_update().await }, "Updating")
    }));
    c.on_logout(on(&weak, shared, |ui, shared| {
        if ctl(ui).get_running() {
            ask_running(ui, shared, |p| async move { p.logout().await }, "Logged out")
        } else {
            // The same as rmdrive --logout
            let status = std::process::Command::new(paths::program()).arg("--logout").status();
            match status {
                Ok(s) if s.success() => notice(ui, shared, "Logged out"),
                Ok(_) => ctl(ui).set_error_text("Could not log out. Try rmdrive --logout in a terminal.".into()),
                Err(e) => ctl(ui).set_error_text(format!("Could not log out: {e}").into()),
            }
        }
        refresh(ui, shared, true);
    }));
    c.on_start_rmdrive(on(&weak, shared, |ui, shared| start(ui, shared)));
    c.on_open_url(|url| dialogs::open_path(url.as_str(), None));
    c.on_dismiss_error(on(&weak, shared, |ui, _| ctl(ui).set_error_text("".into())));

    // Reporting a document
    c.on_open_report(on(&weak, shared, open_report_page));
    c.on_report_pick({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |id| {
            if let Some(ui) = weak.upgrade() {
                report_pick(&ui, &shared, id.to_string());
            }
        }
    });
    c.on_report_choose_file(on(&weak, shared, |ui, shared| {
        let start = ctl(ui).get_mountpoint().to_string();
        let (weak, conn) = (ui.as_weak(), shared.conn.clone());
        shared.rt.spawn(async move {
            let file = choose(conn.as_ref(), "Which document?", &start, false).await;
            if let Some(file) = file {
                let _ = weak.upgrade_in_event_loop(move |ui| report_pick(&ui, &current(), file));
            }
        });
    }));
    c.on_report_preview_changed(on(&weak, shared, |ui, shared| show_report_preview(ui, shared)));
    c.on_report_send(on(&weak, shared, report_send));
    c.on_report_show_files(on(&weak, shared, |_, shared| {
        if let Some(folder) = shared.report_folder.borrow().clone() {
            shared.rt.spawn(crate::desktop::show_folder(folder, None));
        }
    }));

    // Setup
    c.on_connect({
        let (weak, shared) = (weak.clone(), shared.clone());
        move |code| {
            let Some(ui) = weak.upgrade() else { return };
            let code = code.trim().to_string();
            if code.is_empty() {
                return;
            }
            ctl(&ui).set_connecting(true);
            ctl(&ui).set_code_error("".into());
            let weak = ui.as_weak();
            shared.rt.spawn(async move {
                let client = crate::cloud::api::Client::default_client();
                let result = client.register_device(&code).await;
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let c = ctl(&ui);
                    c.set_connecting(false);
                    match result {
                        Ok(()) => {
                            // Stay on this step: it now shows the tablet
                            // being plugged in; "Next" goes on.
                            c.set_logged_in(true);
                            let shared2 = current();
                            start(&ui, &shared2);
                            refresh(&ui, &shared2, true);
                        }
                        Err(crate::cloud::api::CloudError::Auth(_)) => c.set_code_error(
                            "That code didn't work. Codes can only be used once and expire quickly: please get a new one."
                                .into(),
                        ),
                        Err(e) if e.is_offline() => c.set_code_error(
                            "This computer is offline. Connect to the internet and try again.".into(),
                        ),
                        Err(e) => c.set_code_error(format!("Problem with the reMarkable Cloud: {e}").into()),
                    }
                });
            });
        }
    });
    c.on_finish_setup(on(&weak, shared, |ui, shared| {
        app::mark_shown();
        let c = ctl(ui);
        c.set_setup(false);
        c.set_page(0);
        if !c.get_running() && c.get_logged_in() && !c.get_starting() {
            start(ui, shared);
        }
    }));
}

/// The report page for a document, or with "" the list to pick one from.
fn show_report_for(ui: &AppWindow, shared: &Rc<Shared>, target: String) {
    if target.is_empty() {
        open_report_page(ui, shared);
    } else {
        report_pick(ui, shared, target);
    }
}

/// Show the report page, listing the documents that recently didn't open.
fn open_report_page(ui: &AppWindow, shared: &Rc<Shared>) {
    let c = ctl(ui);
    c.set_page(5);
    c.set_report_step(0);
    c.set_report_problems(ModelRc::new(VecModel::from(Vec::<ProblemItem>::new())));
    let Some(conn) = shared.conn.clone() else { return };
    let weak = ui.as_weak();
    shared.rt.spawn(async move {
        let list = async { SettingsProxy::new(&conn).await?.recent().await }.await;
        let list: Value = list.ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let items: Vec<(String, String, String, String, String)> = list
            .as_array()
            .into_iter()
            .flatten()
            .take(5)
            .map(|p| {
                let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
                (s("id"), s("name"), s("error"), s("label"), s("when"))
            })
            .collect();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let items: Vec<ProblemItem> = items
                .into_iter()
                .map(|(id, name, error, label, when)| ProblemItem {
                    id: id.into(),
                    name: name.into(),
                    error: error.into(),
                    label: label.into(),
                    when: when.into(),
                })
                .collect();
            ctl(&ui).set_report_problems(ModelRc::new(VecModel::from(items)));
        });
    });
}

/// Start a report on a document (its id, or a path in the folder).
fn report_pick(ui: &AppWindow, shared: &Rc<Shared>, target: String) {
    let c = ctl(ui);
    c.set_page(5);
    c.set_report_step(1);
    c.set_report_loading(true);
    c.set_report_preview("".into());
    c.set_report_description("".into());
    c.set_report_include_name(false);
    c.set_report_include_files(true);
    let guess = std::path::Path::new(&target)
        .file_stem()
        .filter(|_| target.starts_with('/'))
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "this document".into());
    c.set_report_name(guess.into());
    *shared.report.borrow_mut() = None;
    let seq = {
        let mut s = shared.report_seq.borrow_mut();
        *s += 1;
        *s
    };
    let Some(conn) = shared.conn.clone() else {
        c.set_error_text("Reporting needs the desktop's session bus.".into());
        return;
    };
    let weak = ui.as_weak();
    shared.rt.spawn(async move {
        let result = async { SettingsProxy::new(&conn).await?.report(&target).await }.await;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let shared = current();
            if *shared.report_seq.borrow() != seq {
                return;
            }
            let c = ctl(&ui);
            c.set_report_loading(false);
            let v = match result.map(|t| serde_json::from_str::<Value>(&t)) {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => {
                    c.set_error_text(format!("Could not read the report: {e}").into());
                    c.set_report_step(0);
                    return;
                }
                Err(e) => {
                    let text = match e {
                        zbus::Error::MethodError(_, Some(text), _) => text,
                        e => format!("rM Drive didn't answer: {e}"),
                    };
                    c.set_error_text(text.into());
                    c.set_report_step(0);
                    return;
                }
            };
            let name = v["local_name"].as_str().unwrap_or("").to_string();
            c.set_report_name(name.clone().into());
            *shared.report.borrow_mut() = Some((Report::from_json(&v), name));
            show_report_preview(&ui, &shared);
        });
    });
}

/// The report as it will be sent, with or without the name.
fn report_to_send(ui: &AppWindow, shared: &Shared) -> Option<Report> {
    let report = shared.report.borrow();
    let (report, name) = report.as_ref()?;
    Some(if ctl(ui).get_report_include_name() { report.with_name(name) } else { report.clone() })
}

fn show_report_preview(ui: &AppWindow, shared: &Shared) {
    let text = report_to_send(ui, shared)
        .map(|r| {
            let body = crate::report::issue_body("", &r, r.log.len());
            // What the user writes goes first; show the rest
            let rest = body.split_once("### What rM Drive saw").map(|(_, b)| b).unwrap_or(&body);
            format!("Title: {}\n\n### What rM Drive saw{rest}", r.title)
        })
        .unwrap_or_default();
    ctl(ui).set_report_preview(text.into());
}

/// Open the issue in the browser, and get the files if asked.
fn report_send(ui: &AppWindow, shared: &Rc<Shared>) {
    let Some(report) = report_to_send(ui, shared) else { return };
    let c = ctl(ui);
    let url = crate::report::issue_url(c.get_report_description().as_str(), &report);
    dialogs::open_path(&url, None);
    c.set_report_step(2);
    c.set_report_files_ready(false);
    *shared.report_folder.borrow_mut() = None;
    if !c.get_report_include_files() {
        return;
    }
    c.set_report_files_text("Downloading the document and drawing it\u{2026}".into());
    let Some(conn) = shared.conn.clone() else { return };
    let (weak, id) = (ui.as_weak(), report.id.clone());
    shared.rt.spawn(async move {
        let result = async { SettingsProxy::new(&conn).await?.save_report_files(&id).await }.await;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let shared = current();
            let c = ctl(&ui);
            match result {
                Ok(folder) => {
                    let folder = PathBuf::from(folder);
                    let names: Vec<String> = std::fs::read_dir(&folder)
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect();
                    let mut names = names;
                    names.sort();
                    c.set_report_files_text(
                        format!(
                            "{} {} in {}. Drop {} on the issue's text box on GitHub.",
                            names.join(" and "),
                            if names.len() == 1 { "is" } else { "are" },
                            folder.display(),
                            if names.len() == 1 { "it" } else { "them" }
                        )
                        .into(),
                    );
                    c.set_report_files_ready(true);
                    shared.rt.spawn(crate::desktop::show_folder(folder.clone(), None));
                    *shared.report_folder.borrow_mut() = Some(folder);
                }
                Err(e) => {
                    let text = match e {
                        zbus::Error::MethodError(_, Some(text), _) => text,
                        e => e.to_string(),
                    };
                    c.set_report_files_text(format!("Could not get the files: {text}").into());
                }
            }
        });
    });
}

/// Start rM Drive in the background: through its service if it has one.
fn start_rmdrive() -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    if service::is_enabled() {
        Command::new("systemctl").args(["--user", "start", service::UNIT_NAME]).spawn()?;
        return Ok(());
    }
    let mut child = Command::new(paths::program())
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
async fn choose_folder(conn: Option<&zbus::Connection>, title: &str, start: &str) -> Option<String> {
    choose(conn, title, start, true).await
}

/// Let the user pick a folder or a file.
async fn choose(conn: Option<&zbus::Connection>, title: &str, start: &str, directory: bool) -> Option<String> {
    if let Some(conn) = conn {
        match portal_choose(conn, title, start, directory).await {
            Ok(folder) => return folder,
            Err(e) => log::info!("No file chooser portal ({e}); trying zenity or kdialog"),
        }
    }
    let (title, start) = (title.to_string(), start.to_string());
    tokio::task::spawn_blocking(move || {
        if directory {
            dialogs::choose_folder(&title, &start)
        } else {
            dialogs::choose_file(&title, &start)
        }
    })
    .await
    .ok()
    .flatten()
}

async fn portal_choose(conn: &zbus::Connection, title: &str, start: &str, directory: bool) -> zbus::Result<Option<String>> {
    use zbus::zvariant::{OwnedValue, Value as ZValue};
    let token = format!("rmdrive{}", rand::random::<u32>());
    let sender = conn.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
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
    options.insert("directory", ZValue::from(directory));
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
    let Some(answer) = answers.next().await else { return Ok(None) };
    let (code, results): (u32, HashMap<String, OwnedValue>) = answer?.body().deserialize()?;
    if code != 0 {
        return Ok(None); // Cancelled
    }
    let uris: Vec<String> = match results.get("uris") {
        Some(v) => v.try_clone().ok().and_then(|v| Vec::<String>::try_from(v).ok()).unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(uris.first().and_then(|u| u.strip_prefix("file://")).map(percent_decode))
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

/// Open the app window in its own process (from the tray, or at the first
/// start).
pub fn open(token: Option<&str>) {
    spawn_window(&["--app"], token)
}

/// Open the app window on its report page for a document (from a
/// notification); an open window shows it instead.
pub fn open_report(doc_id: &str, token: Option<&str>) {
    spawn_window(&["--report", doc_id], token)
}

fn spawn_window(args: &[&str], token: Option<&str>) {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new(paths::program());
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    if let Some(t) = token {
        cmd.env("XDG_ACTIVATION_TOKEN", t).env("DESKTOP_STARTUP_ID", t);
    }
    match cmd.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => log::warn!("Could not open the rM Drive window: {e}"),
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

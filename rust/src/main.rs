//! rM Drive: the reMarkable Cloud as a folder.

// A fast allocator, the same on every build (musl's own is slow)
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod anonymize;
mod app;
#[cfg(feature = "gui")]
mod app_window;
mod backup;
mod cloud;
mod config;
#[cfg(feature = "gui")]
mod decorations;
mod desktop;
mod dialogs;
mod fs;
mod ipc;
mod migrate;
mod paths;
mod render;
mod rendercache;
mod report;
mod requester;
mod service;
mod status;
mod updates;

use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;

use crate::app::App;
use crate::cloud::api::{Client, CloudError, DEVICE_REGISTER_URL};
use crate::cloud::tree::{Tree, ROOT_ID};
use crate::config::Mode;
use crate::status::status;

#[derive(Parser, Debug)]
#[command(name = "rmdrive", version = app::VERSION, about = "The reMarkable Cloud as a folder")]
struct Options {
    /// Mount point of filesystem (default: ~/reMarkable)
    mountpoint: Option<String>,
    /// Enable verbose output (-vv for even more verbosity)
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
    /// Type of files to mount
    #[arg(short, long, value_parser = ["annot", "orig", "raw", "meta"])]
    mode: Option<String>,
    /// Write a default configurations file
    #[arg(long)]
    write_config: bool,
    /// Enable the allow_other FUSE flag
    #[arg(long)]
    allow_other: bool,
    /// Don't show an icon in the system tray
    #[arg(long)]
    no_tray: bool,
    /// Don't show desktop notifications
    #[arg(long)]
    no_notifications: bool,
    /// Start (or stop starting) rM Drive at login, then exit
    #[arg(long, value_parser = ["on", "off"])]
    autostart: Option<String>,
    /// Add (or remove) rM Drive in the desktop's app menu, then exit
    #[arg(long, value_parser = ["on", "off"])]
    menu_entry: Option<String>,
    /// Unmount, stop starting at login, and forget the login and cached file
    /// list on this computer, then exit
    #[arg(long)]
    logout: bool,
    /// Save every document as a .zip (handwriting and all) in FOLDER
    /// (default: ~/reMarkable-backup), then exit; only changed documents are
    /// downloaded again
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "FOLDER")]
    backup: Option<String>,
    /// Open the folder, mounting it first if needed (the app menu entry's "Open reMarkable folder")
    #[arg(long)]
    launch: bool,
    /// Open the rM Drive app: setup, settings and status (starts rM Drive
    /// too, if needed)
    #[arg(long, alias = "settings")]
    app: bool,
    /// Report a problem with a document in the reMarkable folder: opens
    /// the app with the report filled in, to send as a GitHub issue (without
    /// FILE, on the page that lists documents that recently failed)
    #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = "")]
    report: Option<String>,
    /// Render a raw document zip to a PDF (for testing the renderer)
    #[arg(long, hide = true, num_args = 2, value_names = ["ZIP", "PDF"])]
    render_zip: Option<Vec<String>>,
}

fn main() {
    std::process::exit(real_main());
}

fn real_main() -> i32 {
    let mut options = Options::parse();
    let level = match options.verbose {
        0 => "warn",
        1 => "info",
        _ => "debug",
    };
    // The app window's libraries warn about things the user can't change
    let level = if (options.app || options.report.is_some()) && options.verbose == 0 {
        "rmdrive=warn,error"
    } else {
        level
    };
    report::init_logging(level);
    if let Some(args) = &options.render_zip {
        return render_zip(&args[0], &args[1]);
    }
    migrate::migrate(); // From RMfuse, the former name; only acts once
    if let Some(file) = &options.report {
        #[cfg(feature = "gui")]
        {
            // A file in the folder, or (from a notification) a document id
            let path = std::path::Path::new(file);
            let target = if !file.is_empty() && path.exists() {
                std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| file.clone())
            } else {
                file.clone()
            };
            return app_window::run_report(Some(target));
        }
        #[cfg(not(feature = "gui"))]
        {
            eprintln!("This rmdrive was built without its app window, which reports documents ({file}).");
            return 1;
        }
    }
    if options.app {
        #[cfg(feature = "gui")]
        return app_window::run();
        #[cfg(not(feature = "gui"))]
        {
            eprintln!(
                "This rmdrive was built without its app window; the settings are in {}",
                paths::config_file().display()
            );
            return 1;
        }
    }
    if options.write_config {
        if let Err(e) = config::write_default_config() {
            eprintln!("Could not write the configuration: {e}");
            return 1;
        }
        return 0;
    }
    let settings = config::load();
    let mountpoint = options.mountpoint.take().unwrap_or_else(|| {
        if settings.mountpoint.is_empty() { migrate::NEW_MOUNTPOINT.into() } else { settings.mountpoint.clone() }
    });
    let mountpoint = paths::expand_user(&mountpoint);
    let mode = options.mode.as_deref().and_then(Mode::parse).unwrap_or(settings.mode);

    if let Some(v) = &options.autostart {
        return set_autostart(v == "on", &mountpoint);
    }
    if let Some(v) = &options.menu_entry {
        return set_menu_entry(v == "on");
    }
    if options.logout {
        return logout(&mountpoint);
    }
    if options.launch {
        if let Some(code) = launch(&mountpoint) {
            return code;
        }
    }

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("runtime");
    let client = Arc::new(Client::default_client());
    if options.backup.is_none() && !paths::is_mount(&mountpoint) && !mountpoint.is_dir() {
        if let Err(e) = std::fs::create_dir(&mountpoint) {
            log::error!("{} directory does not exist ({e})", mountpoint.display());
            return libc::ENOTDIR;
        }
        log::info!("Created {}", mountpoint.display());
    }
    if options.backup.is_none() && paths::is_mount(&mountpoint) {
        log::error!("{} is a mount point already", mountpoint.display());
        return libc::EEXIST;
    }
    // Without a login, started from the desktop: the app window asks for
    // the one-time code, and starts rM Drive once it has it
    #[cfg(feature = "gui")]
    if options.backup.is_none()
        && !client.has_device_token()
        && !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
        && (std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some())
    {
        log::info!("Not logged in; opening the app to connect");
        return app_window::run();
    }
    // Ask for a one-time code, if needed
    if let Err(e) = rt.block_on(prompt_register_device(&client)) {
        log::error!("Could not connect to the reMarkable Cloud: {e}");
        eprintln!("Could not connect to the reMarkable Cloud: {e}");
        return libc::EACCES;
    }
    let tree = Arc::new(Tree::new(client));
    if let Some(folder) = options.backup.take() {
        return rt.block_on(backup::run_cli(&tree, Some(folder)));
    }
    mount(rt, tree, mountpoint, mode, &options)
}

fn render_zip(input: &str, output: &str) -> i32 {
    let run = || -> anyhow::Result<()> {
        let data = std::fs::read(input)?;
        let (doc_id, files) = cloud::tree::read_raw_document(&data).map_err(anyhow::Error::msg)?;
        let files: HashMap<String, Vec<u8>> = files.into_iter().collect();
        let started = std::time::Instant::now();
        let pdf = render::render(&doc_id, &files, None, config::load().template_alpha, &HashMap::new())?;
        eprintln!("Rendered in {} ms, {} bytes", started.elapsed().as_millis(), pdf.len());
        std::fs::write(output, pdf)?;
        Ok(())
    };
    match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

async fn prompt_register_device(client: &Client) -> Result<(), CloudError> {
    if client.has_device_token() {
        match client.renew_token().await {
            Ok(()) => return Ok(()),
            Err(CloudError::Auth(e)) => {
                log::error!("{e}; a new one-time code is needed");
                client.forget_device_token();
            }
            // Offline: go on, and connect later
            Err(e) => {
                log::warn!("Cannot reach the reMarkable Cloud: {e}");
                if e.is_offline() {
                    status().offline();
                }
                return Ok(());
            }
        }
    }
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if !terminal && !dialogs::graphical_prompt_available() {
        return Err(CloudError::Auth(
            "Device is not registered, and there is no terminal or desktop to ask for a one-time code.  Run rmdrive once in a terminal to register."
                .into(),
        ));
    }
    let mut problem: Option<String> = None;
    for _ in 0..3 {
        let p = problem.clone();
        let code = tokio::task::spawn_blocking(move || if terminal { ask_code_terminal(p) } else { ask_code_graphical(p) })
            .await
            .ok()
            .flatten();
        let Some(code) = code.filter(|c| !c.trim().is_empty()) else {
            return Err(CloudError::Auth("No one-time code given".into()));
        };
        match client.register_device(&code).await {
            Ok(()) => return Ok(()),
            Err(e @ CloudError::Auth(_)) => {
                let p = format!("That code did not work ({e}).  Codes can only be used once; please get a new one.");
                log::error!("{p}");
                problem = Some(p);
            }
            Err(e) => return Err(e),
        }
    }
    Err(CloudError::Auth("Could not register with the reMarkable Cloud".into()))
}

fn ask_code_terminal(problem: Option<String>) -> Option<String> {
    match problem {
        Some(p) => println!("\n{p}"),
        None => println!(
            "rM Drive needs to be registered with the reMarkable Cloud.  To do
this, please visit
    {DEVICE_REGISTER_URL}
to get a one-time code.

(You may be prompted to log into your reMarkable account.  If
this happens, you may not be redirected to the one-time code page.
In this case, you may open the above link a second time to get the
code.)"
        ),
    }
    print!("\nEnter the one-time code: ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok()?;
    Some(line.trim().to_string())
}

fn ask_code_graphical(problem: Option<String>) -> Option<String> {
    if problem.is_none() {
        dialogs::open_path(DEVICE_REGISTER_URL, None);
    }
    let text = format!(
        "{}rM Drive needs to be connected to your reMarkable account.\n\nYour browser should now show {DEVICE_REGISTER_URL}\n(log in if asked, then open the page again).\n\nEnter the one-time code shown there:",
        problem.map(|p| p + "\n\n").unwrap_or_default()
    );
    dialogs::ask_graphically(&text)
}

fn set_autostart(on: bool, mountpoint: &std::path::Path) -> i32 {
    let result = if on { service::enable(mountpoint, false) } else { service::disable(true) };
    match result {
        Ok(()) if on => {
            println!("rM Drive will mount {} when you log in.", mountpoint.display());
            println!("To start it now:  systemctl --user start rmdrive");
            0
        }
        Ok(()) => {
            println!("rM Drive will no longer start at login.");
            0
        }
        Err(e) => {
            eprintln!("Could not change autostart: {e}");
            1
        }
    }
}

fn set_menu_entry(on: bool) -> i32 {
    if on {
        match service::install_menu_entry() {
            Ok(p) => {
                println!("Added to the app menu: {}", p.display());
                0
            }
            Err(e) => {
                eprintln!("Could not change the app menu entry: {e}");
                1
            }
        }
    } else {
        service::remove_menu_entry();
        println!("Removed from the app menu.");
        0
    }
}

fn unmount_command(mountpoint: &std::path::Path) -> std::io::Result<std::process::Output> {
    let fusermount = service::which("fusermount3").or_else(|| service::which("fusermount"));
    match fusermount {
        Some(f) => std::process::Command::new(f).arg("-u").arg(mountpoint).output(),
        None => std::process::Command::new("umount").arg(mountpoint).output(),
    }
}

/// Detach the folder even while it is in use.
fn unmount_command_lazy(mountpoint: &std::path::Path) -> std::io::Result<std::process::Output> {
    let fusermount = service::which("fusermount3").or_else(|| service::which("fusermount"));
    match fusermount {
        Some(f) => std::process::Command::new(f).arg("-uz").arg(mountpoint).output(),
        None => std::process::Command::new("umount").arg("-l").arg(mountpoint).output(),
    }
}

fn logout(mountpoint: &std::path::Path) -> i32 {
    if let Err(e) = service::disable(true) {
        eprintln!("Could not stop the rM Drive service: {e}");
    }
    if paths::is_mount(mountpoint) {
        match unmount_command(mountpoint) {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                eprintln!(
                    "Could not unmount {}: {}\nClose any programs using it (or quit rM Drive from its tray menu) and try again.",
                    mountpoint.display(),
                    String::from_utf8_lossy(&o.stderr).trim()
                );
                return 1;
            }
            Err(e) => {
                eprintln!("Could not unmount {}: {e}", mountpoint.display());
                return 1;
            }
        }
    }
    for path in app::forget_everything() {
        println!("Cleared {}", path.display());
    }
    println!("Logged out.  rM Drive will ask for a new one-time code next time.");
    println!("{}", app::REMINDER);
    0
}

/// Open the folder, mounting it first if needed.  None means: go on and
/// mount it in this process.
fn launch(mountpoint: &std::path::Path) -> Option<i32> {
    if paths::is_mount(mountpoint) {
        dialogs::open_path(&mountpoint.display().to_string(), None);
        return Some(0);
    }
    if service::is_enabled() {
        let _ = std::process::Command::new("systemctl").args(["--user", "start", service::UNIT_NAME]).status();
        for _ in 0..60 {
            if paths::is_mount(mountpoint) {
                dialogs::open_path(&mountpoint.display().to_string(), None);
                return Some(0);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        return Some(1);
    }
    None
}

/// How often to try again while offline
const OFFLINE_RETRY_SECONDS: u64 = 30;

/// Check the cloud for changes regularly, so they show up without waiting
/// for someone to look.  The interval is read from the settings each time.
async fn background_refresh(fs: Arc<fs::RmFs>) {
    loop {
        let seconds = config::refresh_seconds();
        // While offline, look again soon, so it reconnects by itself
        let offline = status().is_offline();
        let wait = if offline { OFFLINE_RETRY_SECONDS.min(seconds.unwrap_or(60)) } else { seconds.unwrap_or(60) };
        tokio::time::sleep(Duration::from_secs(wait)).await;
        if seconds.is_none() && !status().is_offline() {
            continue;
        }
        fs.tree.invalidate();
        match fs.tree.get_by_id(ROOT_ID).await {
            Ok(_) => {
                status().connected();
                status().synced();
            }
            Err(e) if e.is_offline() => status().offline(),
            Err(e) => log::warn!("Background refresh failed: {e}"),
        }
    }
}

fn mount(rt: tokio::runtime::Runtime, tree: Arc<Tree>, mountpoint: PathBuf, mode: Mode, options: &Options) -> i32 {
    let fs = fs::RmFs::new(tree, mode);
    let handler = fs::FuseHandler { fs: fs.clone(), rt: rt.handle().clone() };
    let mut config = fuser::Config::default();
    config.mount_options = vec![fuser::MountOption::FSName("rmdrive".into()), fuser::MountOption::DefaultPermissions];
    if options.allow_other {
        config.acl = fuser::SessionACL::All;
    }
    config.n_threads = Some(4);
    let mut session = match fuser::Session::new(handler, &mountpoint, &config) {
        Ok(s) => s,
        Err(e) => {
            log::error!("Could not mount {}: {e}", mountpoint.display());
            eprintln!("Could not mount {}: {e}", mountpoint.display());
            return 1;
        }
    };
    log::info!("Mounting on {}", mountpoint.display());
    let mut unmounter = session.unmount_callable();
    let app = App::new(fs.clone(), mountpoint.clone());
    // The FUSE loop runs on its own thread; when it ends (unmounted from
    // outside, say), rM Drive quits.
    let fuse_done = Arc::new(tokio::sync::Notify::new());
    let done = fuse_done.clone();
    let fuse_thread = std::thread::spawn(move || {
        let result = session.run();
        done.notify_one();
        result
    });

    let tray = !options.no_tray;
    let notifications = !options.no_notifications;
    let launch = options.launch;
    rt.block_on(async {
        let _bus = ipc::serve(app.clone()).await;
        let desktop = if tray || notifications {
            Some(desktop::Desktop::start(app.clone(), tray, notifications).await)
        } else {
            None
        };
        {
            let app = app.clone();
            tokio::spawn(async move {
                app.fs.refresh().await; // Load the file list straight away
                if launch {
                    app.open_folder(None);
                }
                let has_display = std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some();
                if let (Some(desktop), true, true) = (desktop, tray, has_display) {
                    // Without a tray icon the app window is the way to the
                    // settings, so it opens at every start; with one, only
                    // the first time.  Someone who hid the icon on purpose
                    // opens the app from the app menu instead.
                    let first = app::first_run();
                    let hidden = !*app.show_tray.borrow();
                    if first || (!hidden && !desktop.tray_available().await) {
                        desktop::open_app(None);
                    }
                }
            });
        }
        tokio::spawn(background_refresh(fs.clone()));
        tokio::spawn(app.clone().check_for_updates());
        tokio::spawn(app.clone().backup_on_changes());
        if updates::updated_since_last_run() {
            status().notify("rM Drive was updated", "You are using the newest version.");
        }
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal");
        tokio::select! {
            _ = app.quit.notified() => {}
            _ = fuse_done.notified() => {}
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    });
    log::info!("Unmounting {}", mountpoint.display());
    if let Err(e) = unmounter.unmount() {
        log::debug!("Unmount: {e}");
    }
    // The folder is detached at once, but the FUSE thread only ends once
    // no program has anything open in it any more: a file manager window
    // showing it or a terminal in it can keep it going for as long as they
    // stay open.  So wait for it only briefly (it usually ends within a few
    // milliseconds): rM Drive must quit when asked.  Files still uploading
    // get longer, as quitting would lose them.
    let waited = std::time::Instant::now();
    loop {
        let fuse_running = !fuse_thread.is_finished() && waited.elapsed() < Duration::from_millis(500);
        let uploading = fs.uploading() && waited.elapsed() < Duration::from_secs(30);
        if !fuse_running && !uploading {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if fuse_thread.is_finished() {
        let _ = fuse_thread.join();
    } else {
        log::warn!("{} is still in use; quitting anyway", mountpoint.display());
        let _ = unmount_command_lazy(&mountpoint);
        rt.shutdown_timeout(Duration::from_secs(2));
        std::process::exit(0);
    }
    rt.shutdown_timeout(Duration::from_secs(2));
    0
}

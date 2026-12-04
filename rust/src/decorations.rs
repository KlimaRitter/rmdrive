//! Native title bars for the app window.
//!
//! On Wayland, winit asks the compositor to draw the title bar.  KDE, Sway
//! and most others do, but GNOME never does: there winit falls back to its
//! own Adwaita lookalike, which doesn't match the desktop.  GNOME does draw
//! its real title bar around X11 windows, so where the compositor won't draw
//! one we open the window through XWayland instead.
//!
//! `RMDRIVE_WAYLAND=1` keeps the window on Wayland anyway, for example when
//! fractional scaling makes XWayland windows blurry.

/// Picks the X11 backend when we're on Wayland, the compositor doesn't draw
/// title bars and XWayland is there.  Must run before the first window.
pub fn select_backend() {
    if !wants_x11() {
        return;
    }
    use slint::winit_030::winit::{event_loop::EventLoop, platform::x11::EventLoopBuilderExtX11};
    let mut builder = EventLoop::with_user_event();
    builder.with_x11();
    if let Err(e) = slint::BackendSelector::new().with_winit_event_loop_builder(builder).select() {
        log::warn!("Could not open the window through XWayland: {e}");
    }
}

fn wants_x11() -> bool {
    let set = |var| std::env::var_os(var).is_some_and(|v| !v.is_empty());
    // Respect an explicit choice
    if set("SLINT_BACKEND") || set("RMDRIVE_WAYLAND") {
        return false;
    }
    if !set("WAYLAND_DISPLAY") || !set("DISPLAY") {
        return false;
    }
    match compositor_draws_title_bars() {
        Some(draws) => !draws,
        None => false,
    }
}

/// Whether the Wayland compositor offers xdg-decoration, the protocol for
/// asking it to draw the title bar.  None if we can't reach it.
fn compositor_draws_title_bars() -> Option<bool> {
    use wayland_client::{protocol::wl_registry, Connection, Dispatch, QueueHandle};

    struct Globals {
        decorations: bool,
    }
    impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
        fn event(
            state: &mut Self,
            _: &wl_registry::WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global { interface, .. } = event {
                if interface == "zxdg_decoration_manager_v1" {
                    state.decorations = true;
                }
            }
        }
    }

    let conn = Connection::connect_to_env().ok()?;
    let mut queue = conn.new_event_queue();
    let _registry = conn.display().get_registry(&queue.handle(), ());
    let mut globals = Globals { decorations: false };
    queue.roundtrip(&mut globals).ok()?;
    Some(globals.decorations)
}

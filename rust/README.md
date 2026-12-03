# rM Drive (Rust)

This is rM Drive: the reMarkable Cloud as a folder.  It replaced the earlier
Python version (still in `rmdrive/` for reference), with the same command
line, settings and files, so either can take over from the other:

- `~/.config/rmdrive/auth.json` (the login; the old `~/.config/rmcl` login is read too)
- `~/.config/rmdrive/config.ini` (settings)
- `~/.cache/rmdrive/cache.db` (file list cache) and `~/.cache/rmdrive/rendered` (rendered PDFs)
- backups with `.rmdrive-backup.json`, the systemd unit `rmdrive.service`, the app menu entry

## Building

    cd rust
    cargo build --release        # target/release/rmdrive

    cargo build --release --no-default-features   # without the settings window

Releases are built for x86_64 and ARM64 against glibc 2.28 (with
`cargo zigbuild`) by `.github/workflows/rust.yml`, and published from master
as the `latest` release, which `install.sh` downloads and the update check
follows.  They link only libc and libm.

Nothing is needed at run time except `fusermount3` (from the `fuse3`
package), which every FUSE 3 system has.  No libfuse, no D-Bus or GTK
libraries, no Python: fonts, icons and the welcome page are built in.

The settings window (`rmdrive --settings`, `src/settings_window.rs` and
`ui/settings.slint`) is drawn with [Slint](https://slint.dev), used under its
royalty-free license (the window credits it with "Made with Slint").  Slint
loads X11 or Wayland, fontconfig and OpenGL only when the window opens, so
rmdrive still runs where they are missing.  The window talks to the running
rmdrive over the session bus (`src/ipc.rs`: `io.github.KlimaRitter.rmdrive`,
the same JSON as the welcome page), and edits `config.ini` when it isn't
running.  Musl builds can't load those libraries, which is why releases are
glibc builds.

## What's in it

| Python | Rust | |
|---|---|---|
| `cloud/` (sync v3/v4 client) | `src/cloud/` | reqwest + rustls; same root/blob/index handling, conflict retries, token renewal |
| `fuse.py` (pyfuse3) | `src/fs.rs` (fuser, no libfuse) | all modes, `.mode`, uploads, raw zip import, rename/move/delete, desktop trash |
| `render.py`, rmscene | `src/render/` | own v6 `.rm` parser, v3/v5 parser, pens, templates (built-in, `.template`, SVG, PNG), typed text, PDF merge with lopdf |
| `backup.py` | `src/backup.rs` | incremental, same manifest |
| `desktop.py` (jeepney) | `src/desktop.rs` | tray via ksni, notifications and FileManager1 via zbus |
| `welcome.py`, `preferences.py` | `src/welcome.rs`, `src/app.rs` | same page, same API |
| (new) | `src/settings_window.rs`, `ui/settings.slint`, `src/ipc.rs` | settings window, D-Bus interface |
| `service.py`, `migrate.py`, `updates.py` | same names | |

## Tests

    cargo test                                           # unit tests
    python rust/tests/compare_render.py                  # renders with both, compares pixels
    sudo PYTHON=python rust/tests/e2e.sh                 # real FUSE mount against the fake cloud

The last two use the Python version's test fakes (`tests/fakecloud.py`,
`tests/v6pages.py`), so they need its dependencies.

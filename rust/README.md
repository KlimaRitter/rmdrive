# rM Drive in Rust (experiment)

A complete rewrite of rM Drive in Rust, kept apart from the Python version
to see how it compares.  It is **an experiment, not a release**: it has been
tested against a fake cloud, not yet against a real reMarkable account.

It is one program, `rmdrive`, with the same command line, settings and files
as the Python version, so the two can be swapped:

- `~/.config/rmdrive/auth.json` (the login; the old `~/.config/rmcl` login is read too)
- `~/.config/rmdrive/config.ini` (settings)
- `~/.cache/rmdrive/cache.db` (file list cache) and `~/.cache/rmdrive/rendered` (rendered PDFs)
- backups with `.rmdrive-backup.json`, the systemd unit `rmdrive.service`, the app menu entry

## Building

    cd rust
    cargo build --release        # target/release/rmdrive

Nothing is needed at run time except `fusermount3` (from the `fuse3`
package), which every FUSE 3 system has.  No libfuse, no D-Bus or GTK
libraries, no Python: fonts, icons and the welcome page are built in.

## What's in it

| Python | Rust | |
|---|---|---|
| `cloud/` (sync v3/v4 client) | `src/cloud/` | reqwest + rustls; same root/blob/index handling, conflict retries, token renewal |
| `fuse.py` (pyfuse3) | `src/fs.rs` (fuser, no libfuse) | all modes, `.mode`, uploads, raw zip import, rename/move/delete, desktop trash |
| `render.py`, rmscene | `src/render/` | own v6 `.rm` parser, v3/v5 parser, pens, templates (built-in, `.template`, SVG, PNG), typed text, PDF merge with lopdf |
| `backup.py` | `src/backup.rs` | incremental, same manifest |
| `desktop.py` (jeepney) | `src/desktop.rs` | tray via ksni, notifications and FileManager1 via zbus |
| `welcome.py`, `preferences.py` | `src/welcome.rs`, `src/app.rs` | same page, same API |
| `service.py`, `migrate.py`, `updates.py` | same names | |

## Tests

    cargo test                                           # unit tests
    python rust/tests/compare_render.py                  # renders with both, compares pixels
    sudo PYTHON=python rust/tests/e2e.sh                 # real FUSE mount against the fake cloud

The last two use the Python version's test fakes (`tests/fakecloud.py`,
`tests/v6pages.py`), so they need its dependencies.

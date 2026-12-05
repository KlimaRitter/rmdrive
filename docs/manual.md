# rM Drive manual

Everything about installing, using and configuring rM Drive. For a short
overview, see the [README](../README.md) or the
[website](https://klimaritter.github.io/rmdrive/).

## Installation

You need Linux (x86_64 or ARM64) and FUSE 3. Your reMarkable account must
have a tablet paired with it; the cloud refuses access to accounts without
one.

```
curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash
```

You are welcome to [read the script](../install.sh) first. It:

1. installs FUSE 3 with your package manager if it is missing (on Arch,
   Debian/Ubuntu, Fedora, openSUSE and distributions based on them; this
   asks for your password),
2. downloads rM Drive, one ready-made program, to
   `~/.local/share/rmdrive`,
3. puts the `rmdrive` command in `~/.local/bin`, and adds **rM Drive**
   to your app menu.

The program needs nothing beyond the C library every desktop distribution
has (glibc 2.28 or newer: from Debian 10, Ubuntu 18.10, Fedora 29 and RHEL 8
on), so it runs on any current Linux distribution. An earlier installation of
rM Drive's older Python version, or of RMfuse, is replaced, keeping your login
and settings.

Updates are offered in rM Drive's menu; running the installer again updates
too. To remove rM Drive, see [Uninstalling](#uninstalling).

### By hand

Download `rmdrive-x86_64` or `rmdrive-aarch64` from the
[latest release](https://github.com/KlimaRitter/rmdrive/releases/tag/latest),
make it executable and run it; it needs nothing but FUSE 3 (`fusermount3`).
Or build it yourself with [Rust](https://rustup.rs):

```
git clone https://github.com/KlimaRitter/rmdrive.git
cd rmdrive
cargo build --release      # the program is target/release/rmdrive
```

The `rmfuse` package on PyPI and the `rmfuse` package in the AUR are the old
version, which no longer works with the reMarkable Cloud. macOS (with macFUSE)
and Windows (through WSL) worked with the original RMfuse but are not
supported by this version.

## First start

```
rmdrive ~/reMarkable
```

The folder is created if needed. The first time, rM Drive asks for a one-time
code from <https://my.remarkable.com/device/desktop/connect>. Log in there with
the account your tablet uses and type the code in. Without a terminal, for
example when started from the app menu, the rM Drive app asks for it in its
setup. rM Drive keeps its login in `~/.config/rmdrive/auth.json`.

Your files now appear in `~/reMarkable`. Use `-v` or `-vv` to see what rM Drive
is doing. To stop it, use the tray menu, or:

```
fusermount3 -u ~/reMarkable
```

## The rM Drive app

**rM Drive** in the app menu (or `rmdrive --app`) opens the rM Drive app, a
window that fits in on GNOME and KDE. Opening it also starts rM Drive, if it
isn't running yet.

The first time, it walks you through a short setup: what rM Drive does,
connecting your reMarkable account with a one-time code, how documents
appear, backups, and starting at login. **Run setup** on its Account page
goes through it again.

After that, it has a page for each part of rM Drive:

- **Overview**: the folder, whether rM Drive is connected, **Sync now**,
  **Back up now**, and a new version when there is one
- **Documents**: how documents appear, how often to check the cloud, and how
  strongly page templates show in PDFs
- **Backups**: automatic backups, the backup folder, and **Back up now**
- **General**: start at login, looking for updates, and how much space
  opened documents may take
- **Account**: logging out, and running the setup again

Changes apply at once. The app talks to the running rM Drive over D-Bus; when
rM Drive isn't running, it saves to `~/.config/rmdrive/config.ini`, and the
changes apply at the next start. The app menu entry's **Open reMarkable
folder** action goes straight to the files.

## Start at login

```
rmdrive --autostart on
systemctl --user start rmdrive
```

This sets up a systemd user service that mounts `~/reMarkable` when you log
in and restarts rM Drive if it crashes. `rmdrive --autostart off` undoes it, and
`journalctl --user -u rmdrive` shows its log. The **Start at login** switch in
the rM Drive app does the same.

## Logging out

```
rmdrive --logout
```

This unmounts the folder, turns off start at login, and deletes the saved
login and the cached file list (which contains your document names) from this
computer. **Log out…** on the rM Drive app's Account page does the same, after asking for
confirmation. Using rM Drive again then needs a new one-time code.

The reMarkable Cloud gives apps no way to log themselves out, so the computer
stays listed among your devices on [my.remarkable.com](https://my.remarkable.com)
until you remove it there.

## Tray icon and notifications

In a desktop session, rM Drive shows an icon in the system tray. It shows
whether rM Drive is connected, busy or having trouble. Its menu:

- **Open reMarkable folder** and **Sync now**
- **Install update**, when a new version is available
- **Backups**: automatic backups, the backup folder, **Back up now**
- **Settings…**, which opens the rM Drive app
- **Quit and unmount**

rM Drive also shows notifications when uploads finish or fail, when a large
document is taking a while to open, or when the cloud can't be reached.

The icon works in KDE Plasma, XFCE, Cinnamon and most other desktops. GNOME
needs the "AppIndicator and KStatusNotifierItem Support" extension (on Arch:
`sudo pacman -S gnome-shell-extension-appindicator`). **We recommend installing
it on GNOME**: the tray menu is how you reach the settings, backups, updates
and quit. Without a tray icon, rM Drive opens its app every time it starts
instead. Use `--no-tray` or `--no-notifications` to turn these off.

## Updates

When rM Drive was installed with the installer, it checks GitHub once a day for
a newer version. If there is one, you get a notification, and **Install
update** appears in the tray menu. Installing needs no password: it only
updates rM Drive itself, then restarts it. To update from a terminal instead,
run the installer again. To turn the check off, set `check = false` in the
`[updates]` section of the config file.

## Modes

rM Drive can show your documents in four ways. Choose one with `-m`, the tray
menu, or by writing to the `.mode` file at the top of the folder.

| Mode | Shows |
|---|---|
| `annot` (default) | Every document as a PDF, with your handwriting drawn in |
| `orig` | PDFs and EPUBs as they were uploaded, without handwriting; notebooks as PDFs |
| `raw` | Every document as a `.zip` of the files the reMarkable stores (see below) |
| `meta` | Information about each document, as JSON (for debugging) |

```
~/reMarkable $ cat .mode
annot
~/reMarkable $ echo orig > .mode
```

rM Drive checks the cloud for changes every minute. Writing `refresh` to
`.mode`, or choosing **Sync now** in the tray menu, does it right
away.

## Changing things

- **Uploading:** drag or copy PDF or EPUB files into the folder. They appear
  on your reMarkable the next time it syncs. Other kinds of files are refused,
  with a notification.
- **Downloading:** drag or copy documents out of the folder. What you get
  depends on the mode (see above): a PDF with your handwriting drawn in, the
  original file, or the complete reMarkable document as a `.zip`.
- **Folders:** create, rename, move and delete them as usual.
- **Renaming and moving** documents is passed on to the cloud.
- **Deleting** moves documents to the reMarkable trash, shown as the hidden
  `.trash` folder, where you can restore them from the tablet. This includes
  "Move to Trash" in file managers. Deleting from `.trash` removes a document
  for good.
- **Existing documents can't be edited.** To change one, copy it out, edit it,
  and copy it back in as a new document.

## Copying whole documents, with their handwriting

In `raw` mode each document is a `.zip` holding everything the reMarkable
stores for it: the original PDF or EPUB, one file per page of handwriting,
page settings and its name and folder. This is the same format as the
`.rmdoc` files that reMarkable's own apps export.

Copying such a `.zip` or `.rmdoc` into the folder, in any mode, uploads it as
a new document with all its pages and handwriting. It gets a new identity
and takes its name and folder from where you copy it to. You can use this to
duplicate a document, keep complete backups, or move documents between
accounts.

## Backups

Automatic backups are off until you switch them on, during setup or on the
app's Backups page. Then, while rM Drive runs, it keeps a backup of every
document in `~/reMarkable-backup`: whenever its regular check of the cloud
(every minute) finds changes, the changed documents are saved. It only tells you if
something goes wrong. The **Backups** submenu in the tray shows when the
last backup was made, turns automatic backups on or off, opens the backup
folder, and lets you choose another folder.

Each document is a `.zip` with all its pages and handwriting, in the same
folders as on the tablet. Documents you delete on the tablet stay in the
backup. The backup is a plain copy of your documents, not encrypted: keep it
somewhere only you can read, and delete it yourself when you no longer need it
(logging out keeps it).

To back up once without mounting, for example to a USB stick, run

```bash
rmdrive --backup /media/usb/remarkable
```

To restore a document, copy its `.zip` into the rM Drive folder (see above);
reMarkable's own apps can also import it.

## Faster reopening

Documents rM Drive has prepared (PDFs with handwriting drawn in, downloads and
raw zips) are kept in `~/.cache/rmdrive/rendered`. Opening one again is
instant, until it changes on the tablet. Each copy is tied to the document's
exact version and to your rendering settings, so an outdated copy is never
shown. The folder is limited to 1 GB by default, and the copies unused for
longest are removed first. Logging out deletes it.

File previews and desktop search (Dolphin and Nautilus thumbnails, KDE Baloo,
GNOME LocalSearch/Tracker) only see documents you have already opened once.
They never make rM Drive download or draw a document in the background, so
they can't fill your screen with notifications. A document that could not be
drawn is not tried again for 10 minutes.

## Settings

The [rM Drive app](#the-rm-drive-app) changes all of these. They live in `~/.config/rmdrive/config.ini`. Run `rmdrive --write-config` to
create it with the defaults. Among them:

| Section | Setting | Default | Meaning |
|---|---|---|---|
| `mount` | `mountpoint` | `~/reMarkable` | Where the folder appears |
| `mount` | `mode` | `annot` | Which mode to start in |
| `mount` | `refresh_seconds` | `60` | How often to check the cloud for changes (at least 30; 0 turns it off) |
| `render` | `template_alpha` | `0.3` | How strongly page templates show (0 hides them) |
| `cache` | `documents_mb` | `1024` | Space for prepared documents on disk (0 turns it off) |
| `backup` | `folder` | `~/reMarkable-backup` | Where backups are saved |
| `backup` | `auto` | `false` | Back up on its own when documents change |
| `updates` | `check` | `true` | Look for new versions once a day |

## Known limitations

- **Page templates:** rM Drive draws lined, grid, dotted, margin and
  checklist pages with the same spacing as the tablet. reMarkable's template
  files live on the tablet, not in the cloud, and can't be included with
  rM Drive. To have every template drawn exactly as on the tablet, including
  planners, storyboards and music sheets, copy the folder
  `/usr/share/remarkable/templates` from the tablet (over SSH: Settings → Help
  → Copyrights and licenses shows the address and password) to
  `~/.local/share/rmdrive/templates`. Both the current `.template` files and
  older `.svg`/`.png` ones work. The `template_alpha` setting controls how
  strongly templates show, and 0 hides them.
- **File sizes are estimates** in `annot` mode until a document has been
  opened once. A few programs are confused by this; opening the file a second
  time usually helps. For the same reason, reading past the end of a file can
  give a harmless "No data available" error.
- **Open documents are kept in memory**, which can use a lot of memory for
  very large files.
- **Only Linux has been tested** with this version.

## Uninstalling

```
curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash -s -- --uninstall
```

This stops rM Drive, unmounts `~/reMarkable`, and removes the program, the
`rmdrive` command, the app menu entry, start at login and the cached files in
`~/.cache/rmdrive`. FUSE 3 stays installed, as other programs may use it.

Your backups in `~/reMarkable-backup` (or the folder you chose) are kept, and
so are your login and settings in `~/.config/rmdrive`, so installing again
picks up where you left off. To remove the login as well, run `rmdrive
--logout` before uninstalling, or delete `~/.config/rmdrive` afterwards. The
computer stays listed among your devices on
[my.remarkable.com](https://my.remarkable.com) until you remove it there.

## Troubleshooting

- `journalctl --user -u rmdrive` shows the log of the autostart service. For
  rM Drive started by hand, use `rmdrive -v ~/reMarkable` and watch the terminal.

## Reporting problems

Bug reports are very welcome; please open an
[issue](https://github.com/KlimaRitter/rmdrive/issues/new/choose).

**If a document doesn't open or looks wrong,** let rM Drive write the report:
click *Report broken file…* on the notification or the app's Overview banner that says it
didn't open properly, choose *Report a broken file…* in the tray menu or at the
bottom of the app's sidebar, or run `rmdrive --report FILE` with a file from the
rM Drive folder. The report page lists the documents you opened recently, with
those that didn't open properly marked ⚠. rM Drive looks
at the document, draws it again, and opens a GitHub issue in your browser with
what it found: its version, your system, the document's type, page count,
templates, the format of each page file, and its log lines about that
document. It doesn't include what's in the document, and leaves out its name
unless you switch that on. The names of your other documents and folders, your
home folder, user name and computer name are replaced too. You see all of it before anything is sent, and
nothing is sent until you create the issue on GitHub.

Unless you switch it off, it also prepares the document's files for you to drag into the
issue: the reMarkable `.zip` and rM Drive's PDF of it, in a folder called
*rM Drive report* in your home folder. Their name, folder, dates, tags, page
thumbnails and handwriting recognition are removed, and so are the details
hidden inside PDFs and EPUBs (title, author, the program and file they were
made from, XMP metadata, attached files and earlier versions) and the ids of
the tablets that wrote the handwriting. Your
handwriting, typed text and the PDF itself stay, as they are what gets drawn.
**GitHub issues and their attachments are public**: anyone can see and
download them. Only attach the files if nothing personal is on the pages; for
anything private, please make a small test page that shows the same problem
and report that one instead.

**If a document looks different from the tablet** (handwriting in the wrong
place, missing strokes, wrong colours, fonts or line widths), please attach the
same page three times. With all three, the difference can be measured exactly
instead of guessed:

1. **How the tablet shows it.** Export the page as a PDF with reMarkable's own
   desktop or phone app (open the document and use its share or export option,
   choosing PDF), or take a screenshot of the page in the reMarkable phone app.
   A photo of the tablet, taken straight on with the whole page in view, works
   too.
2. **How rM Drive shows it.** Copy the PDF from the rM Drive folder, with
   *Settings → Show documents as → PDF with handwriting* chosen in the tray
   menu.
3. **The reMarkable file itself,** a `.zip` holding everything the tablet
   stores for the document. Either:
   - choose *Settings → Show documents as → reMarkable files (.zip)* in the
     tray menu and copy the document's `.zip` from the rM Drive folder (switch
     back afterwards), or
   - take it from your backup folder (*Backups → Open backup folder*), where
     every document is kept as such a `.zip`.

   GitHub doesn't accept every file type; if it refuses the `.zip`, rename it to
   end in `.zip.txt`.

The `.zip` holds the whole document, so for anything private, please make a
small test page that shows the same problem: a few strokes with the same pen,
colour or text style are usually enough.

For other problems, the output of `journalctl --user -u rmdrive` (see
*Troubleshooting*) helps most.

## Development

rM Drive is written in Rust. To build and test it:

```
cargo test                       # unit tests
cargo build --release            # the program is target/release/rmdrive
cargo build --release --no-default-features   # the same, without the app window
sudo tests/e2e.sh                # mounts the folder for real against an imitation cloud
```

`tests/e2e.sh` runs a debug build (`cargo build` first) against
`tests/fake_cloud.py`, an imitation of the reMarkable Cloud that needs only
Python 3, no account and no network. Run it under `dbus-run-session` to
include the report tests.

### How the code is organised

| Where | What |
|---|---|
| `src/cloud/` | the reMarkable Cloud client (sync v3/v4: root, blobs and index files, conflict retries, token renewal), with reqwest and rustls |
| `src/fs.rs` | the folder itself, with [fuser](https://github.com/cberner/fuser) and no libfuse: all modes, `.mode`, uploads, raw zip import, rename, move, delete, desktop trash |
| `src/render/` | handwriting: its own parser for v6 and v3/v5 `.rm` pages, pens, templates (built-in, `.template`, SVG, PNG), typed text, merged into the PDF with lopdf |
| `src/backup.rs` | incremental backups |
| `src/desktop.rs` | tray icon (ksni), notifications and the file manager (zbus) |
| `src/app_window.rs`, `ui/app.slint`, `src/app.rs` | the app window: setup, settings and status |
| `src/ipc.rs` | the D-Bus interface between the app window and the running rM Drive (`io.github.KlimaRitter.rmdrive`) |
| `src/report.rs`, `src/anonymize.rs` | *Report a broken file* |
| `src/service.rs`, `src/updates.rs`, `src/migrate.rs` | autostart, the update check, taking over older installations |
| `assets/` | fonts and icons built into the program |

The app window is drawn with [Slint](https://slint.dev), used under its
royalty-free license (the Account page credits it with "Made with Slint").
Slint loads X11 or Wayland, fontconfig and OpenGL only when the window opens,
so rM Drive still runs where they are missing.

rM Drive keeps its files where the Python version and RMfuse did, so it takes
over from them without losing anything:

- `~/.config/rmdrive/auth.json`: the login (the old `~/.config/rmcl` login is read too)
- `~/.config/rmdrive/config.ini`: settings
- `~/.cache/rmdrive/cache.db` and `~/.cache/rmdrive/rendered`: the file list and rendered PDFs
- backups with `.rmdrive-backup.json`, the systemd unit `rmdrive.service`, the app menu entry

### Releases

`.github/workflows/rust.yml` builds every change for x86_64 and ARM64 against
glibc 2.28 (with `cargo zigbuild`), so the program links only libc and libm and
runs on every current distribution. From master, the binaries are published
as the `latest` release, which `install.sh` downloads and the update check
follows. Every pull request gets a test build, installed with
`install.sh --pr NUMBER`.

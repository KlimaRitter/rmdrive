# rM Drive

*Formerly RMfuse.*

<p align="center">
  <a href="docs/teaser.mp4"><img src="docs/teaser.gif" alt="A PDF is dragged into the reMarkable folder and appears on the tablet; handwriting written on the tablet appears in the folder as a PDF" width="800"></a>
  <br><sub>16 seconds · click for the video with sound</sub>
</p>

rM Drive shows your reMarkable Cloud as an ordinary folder on your computer,
so moving files to and from your tablet is as easy as with a USB stick:

- **Upload:** drag a PDF or EPUB into the folder, and it's on your
  reMarkable the next time it syncs.
- **Download:** drag any document out of the folder, and you get a PDF with
  your handwriting, highlights and page templates drawn in.

You can also browse, open, rename, move and delete your documents with any
file manager or command-line tool.

It is a [FUSE](https://github.com/libfuse/libfuse) filesystem for Linux, with a tray icon,
automatic backups and a setup page.

<p align="center">
  <img src="docs/screenshots/terminal.png" alt="A terminal listing the folders and documents of a mounted reMarkable Cloud, and switching between showing annotated PDFs and original files" width="640">
</p>

> [!NOTE]
> **This version was developed with AI assistance.** The changes described
> under [What's new in this fork](#whats-new-in-this-fork), including the new
> cloud client, the handwriting renderer, the desktop integration and the
> installer, were written largely by an AI coding assistant (Claude, by
> Anthropic), directed and tested by the maintainer of this fork on a real
> reMarkable account. The code is covered by an automated test suite, but it
> has not had the long real-world use the original RMfuse had. Keep backups of
> anything important, and please report problems.

## Where this project comes from

RMfuse was created by **Robert Schroll** in 2020–2021
([rschroll/rmfuse](https://github.com/rschroll/rmfuse)), together with its
companion libraries [rmcl](https://github.com/rschroll/rmcl) (for talking to
the reMarkable Cloud) and [rmrl](https://github.com/rschroll/rmrl) (for drawing
annotations). It received contributions from f3fora, Ben Rush, Erjan Kalybek
and others.

In 2023 reMarkable replaced the cloud interface that rmcl used, and the
original RMfuse stopped working. The original project has not been updated
for the new interface.

This repository, [KlimaRitter/rmdrive](https://github.com/KlimaRitter/rmdrive), is
a fork by way of [rickythewoof/rmfuse](https://github.com/rickythewoof/rmfuse),
which updated the device registration address. This fork brings RMfuse back
to life on today's reMarkable Cloud and adds a number of new features. The
original design, the filesystem layer and the ideas behind it are Robert
Schroll's work.

As it grew beyond a filesystem, with a tray icon, backups and a setup page,
the fork was renamed **rM Drive**, to tell it apart from the original RMfuse,
whose packages on PyPI and in the AUR no longer work. The `rmfuse` command
still works as another name for `rmdrive`, and installing rM Drive replaces
an RMfuse installation, keeping its login and settings.

## What's new in this fork

- **Works with the current reMarkable Cloud.** rM Drive includes its own client
  for the sync protocol the reMarkable apps have used since 2023, replacing
  rmcl.
- **Handwriting from current tablet software.** Annotations made with
  reMarkable software 3.0 and later use a new file format, which rM Drive draws
  with its own renderer, built on [rmscene](https://github.com/ricklupton/rmscene).
  The same renderer draws the older format too, so rmrl is no longer needed.
- **One program, nothing to build.** rM Drive is written in Rust and comes as
  a single file for x86_64 and ARM64 Linux, with no Python or libraries to
  install. It starts in a fraction of a second and draws handwriting about
  four times as fast as the earlier Python version, which is kept in
  `rmdrive/` for reference.
- **Desktop integration:** a tray icon, notifications, start at login and an
  app menu entry.
- **Better behaviour in file managers:** moving to the trash, creating folders,
  names with `/` in them, duplicate names, and a clear refusal of files that
  can't be uploaded.
- **Copy whole documents with their handwriting**, between folders or
  accounts.
- **Backups:** every document, with its handwriting, saved to a local folder;
  only changes are downloaded.
- **A one-command installer** for Arch, Debian/Ubuntu and Fedora.

## Screenshots

Your reMarkable Cloud in GNOME Files, with previews of the pages:

<p align="center">
  <img src="docs/screenshots/files-grid.png" alt="GNOME Files showing the mounted remarkable folder as a grid: folders such as Books, Lectures and Notes, and documents with previews, including a notebook with handwriting on lined paper, a checklist with ticked boxes, a sketch on grid paper and an annotated article" width="760">
</p>

The same folder as a list. Documents are read-only (the lock), and can be
copied, moved, renamed and deleted like any other file:

<p align="center">
  <img src="docs/screenshots/files-list.png" alt="GNOME Files showing the mounted remarkable folder as a list, with folders, documents with small previews, sizes and modification dates, and the remarkable drive in the sidebar" width="760">
</p>

| Your handwriting, drawn into the PDF | The tray menu |
|---|---|
| <img src="docs/screenshots/annotations.png" alt="A PDF page with pen strokes, a circled word with an arrow to a margin note, a highlighter mark and a highlighted text selection" width="420"> | <img src="docs/screenshots/tray-menu.png" alt="The rM Drive tray menu in GNOME: a status line with a green check, Open reMarkable folder, Sync now, Install update with a blue icon, Settings, and Quit and unmount" width="300"> |

The screenshots use made-up sample documents. The annotated page, the
terminal and the page previews show real output from rM Drive. The Files windows
and the tray menu are illustrations of how GNOME shows them; other desktops
show them in their own style.

## Installation

You need Linux (x86_64 or ARM64) and FUSE 3. Your reMarkable account must
have a tablet paired with it; the cloud refuses access to accounts without
one.

### With the installer (recommended)

```
curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash
```

You are welcome to [read the script](install.sh) first. It:

1. installs FUSE 3 with your package manager if it is missing (on Arch,
   Debian/Ubuntu, Fedora, openSUSE and distributions based on them; this
   asks for your password),
2. downloads rM Drive, one ready-made program, to
   `~/.local/share/rmdrive`,
3. puts the `rmdrive` command in `~/.local/bin`, and adds **rM Drive**
   to your app menu.

The program needs nothing beyond the C library every desktop distribution
has (glibc 2.28 or newer: from Debian 10, Ubuntu 18.10, Fedora 29 and RHEL 8
on), so it runs on any current Linux distribution. An earlier installation of the Python version of rM Drive, or of
RMfuse, is replaced, keeping your login and settings.

Updates are offered in rM Drive's menu; running the installer again updates
too. To remove rM Drive, with its app menu entry and
autostart:

```
curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash -s -- --uninstall
```

### By hand

Download `rmdrive-x86_64` or `rmdrive-aarch64` from the
[latest release](https://github.com/KlimaRitter/rmdrive/releases/tag/latest),
make it executable and run it; it needs nothing but FUSE 3 (`fusermount3`).
Or build it yourself with [Rust](https://rustup.rs):

```
git clone https://github.com/KlimaRitter/rmdrive.git
cd rmdrive/rust
cargo build --release      # the program is target/release/rmdrive
```

The `rmfuse` package on PyPI and the `rmfuse` package in the AUR are the old
version, which no longer works with the reMarkable Cloud. macOS (with macFUSE)
and Windows (through WSL) worked with the original RMfuse but are not
supported by this version.

## Usage

```
rmdrive ~/reMarkable
```

The folder is created if needed. The first time, rM Drive asks for a one-time
code from <https://my.remarkable.com/device/desktop/connect>. Log in there with
the account your tablet uses and type the code in. Without a terminal, for
example when started from the app menu, rM Drive opens that page in your
browser and asks for the code in a small window. rM Drive keeps its login in
`~/.config/rmdrive/auth.json`.

Your files now appear in `~/reMarkable`. Use `-v` or `-vv` to see what rM Drive
is doing. To stop it, use the tray menu, or:

```
fusermount3 -u ~/reMarkable
```

### Welcome and setup

The first time rM Drive starts, it opens a welcome page in your browser. It
explains what rM Drive does and lets you choose the main settings: how
documents appear, backups, starting at login and how often to check for
changes. Changes apply at once. Open it again with **Welcome & setup** in
the tray menu.

The page is served by rM Drive itself and only this computer can reach it. Its
address holds a random key, and it stops after half an hour without use.

### Settings

```
rmdrive --settings
```

opens the settings window, a real app window that fits in on GNOME and KDE:
how documents appear, how often to check the cloud, backups (with the
backup folder and **Back up now**), starting at login, updates, how strongly
page templates show in PDFs, how much space downloaded documents may take,
and logging out. Changes apply at once. It is also in the app menu as
**rM Drive Settings**, and in the tray menu under **Settings → All
settings…**.

While rM Drive is running, the window changes it directly (over D-Bus). When
it isn't, the window saves to `~/.config/rmdrive/config.ini`, and the
changes apply at the next start; **Start rM Drive** starts it.

### Start at login

```
rmdrive --autostart on
systemctl --user start rmdrive
```

This sets up a systemd user service that mounts `~/reMarkable` when you log
in and restarts rM Drive if it crashes. `rmdrive --autostart off` undoes it, and
`journalctl --user -u rmdrive` shows its log. The **Start at login** switch in
the tray menu does the same.

### Logging out

```
rmdrive --logout
```

This unmounts the folder, turns off start at login, and deletes the saved
login and the cached file list (which contains your document names) from this
computer. **Log out…** in the tray menu does the same, after asking for
confirmation. Using rM Drive again then needs a new one-time code.

The reMarkable Cloud gives apps no way to log themselves out, so the computer
stays listed among your devices on [my.remarkable.com](https://my.remarkable.com)
until you remove it there.

### Tray icon and notifications

In a desktop session, rM Drive shows an icon in the system tray. It shows
whether rM Drive is connected, busy or having trouble. Its menu:

- **Open reMarkable folder** and **Sync now**
- **Install update**, when a new version is available
- **Settings**: **All settings…** (the settings window), how to show
  documents, **Start at login** and **Log out…**
- **Quit and unmount**

rM Drive also shows notifications when uploads finish or fail, when a large
document is taking a while to open, or when the cloud can't be reached.

### Updates

When rM Drive was installed with the installer, it checks GitHub once a day for
a newer version. If there is one, you get a notification, and **Install
update** appears in the tray menu. Installing needs no password: it only
updates rM Drive itself, then restarts it. To update from a terminal instead,
run the installer again. To turn the check off, set `check = false` in the
`[updates]` section of the config file.

The icon works in KDE Plasma, XFCE, Cinnamon and most other desktops. GNOME
needs the "AppIndicator and KStatusNotifierItem Support" extension (on Arch:
`sudo pacman -S gnome-shell-extension-appindicator`). **We recommend installing
it on GNOME**: the tray menu is how you reach the settings, backups, updates
and quit. Without a tray icon, rM Drive opens the setup page every time it
starts instead. Use `--no-tray` or `--no-notifications` to turn these off.

### Modes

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

### Changing things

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

### Copying whole documents, with their handwriting

In `raw` mode each document is a `.zip` holding everything the reMarkable
stores for it: the original PDF or EPUB, one file per page of handwriting,
page settings and its name and folder. This is the same format as the
`.rmdoc` files that reMarkable's own apps export.

Copying such a `.zip` or `.rmdoc` into the folder, in any mode, uploads it as
a new document with all its pages and handwriting. It gets a new identity
and takes its name and folder from where you copy it to. You can use this to
duplicate a document, keep complete backups, or move documents between
accounts.

### Backups

While rM Drive runs, it keeps a backup of every document in
`~/reMarkable-backup`: whenever its regular check of the cloud (every minute)
finds changes, the changed documents are saved. It only tells you if
something goes wrong. The **Backups** submenu in the tray shows when the
last backup was made, turns automatic backups on or off, opens the backup
folder, and lets you choose another folder.

Each document is a `.zip` with all its pages and handwriting, in the same
folders as on the tablet. Documents you delete on the tablet stay in the
backup.

To back up once without mounting, for example to a USB stick, run

```bash
rmdrive --backup /media/usb/remarkable
```

To restore a document, copy its `.zip` into the rM Drive folder (see above);
reMarkable's own apps can also import it.

### Faster reopening

Documents rM Drive has prepared (PDFs with handwriting drawn in, downloads and
raw zips) are kept in `~/.cache/rmdrive/rendered`. Opening one again is
instant, until it changes on the tablet. Each copy is tied to the document's
exact version and to your rendering settings, so an outdated copy is never
shown. The folder is limited to 1 GB by default, and the copies unused for
longest are removed first. Logging out deletes it.

### Settings

Settings live in `~/.config/rmdrive/config.ini`. Run `rmdrive --write-config` to
create it with the defaults. Among them:

| Section | Setting | Default | Meaning |
|---|---|---|---|
| `mount` | `mountpoint` | `~/reMarkable` | Where the folder appears |
| `mount` | `mode` | `annot` | Which mode to start in |
| `mount` | `refresh_seconds` | `60` | How often to check the cloud for changes (at least 30; 0 turns it off) |
| `render` | `template_alpha` | `0.3` | How strongly page templates show (0 hides them) |
| `cache` | `documents_mb` | `1024` | Space for prepared documents on disk (0 turns it off) |
| `backup` | `folder` | `~/reMarkable-backup` | Where backups are saved |
| `backup` | `auto` | `true` | Back up on its own when documents change |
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

## Troubleshooting

- `journalctl --user -u rmdrive` shows the log of the autostart service. For
  rM Drive started by hand, use `rmdrive -v ~/reMarkable` and watch the terminal.
- `python -m rmdrive.diagnose DOCUMENT.zip`, run from a checkout of this
  repository with the Python version's dependencies installed, prints
  page sizes, layout settings and where the handwriting is on each page. It
  helps when annotations appear in the wrong place, and doesn't print the
  document's text. Get the `.zip` from `raw` mode.
- `python -m rmdrive.cloud.checkhash` checks, without changing anything, that
  rM Drive addresses files the same way your cloud does.

## Reporting problems

Bug reports are very welcome; please open an
[issue](https://github.com/KlimaRitter/rmdrive/issues/new/choose).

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

rM Drive is in `rust/`; see [rust/README.md](rust/README.md) for how it is
organised.

```
cd rust
cargo test                       # unit tests
cargo build --release
```

Two further tests reuse the Python version's in-memory imitation of the
reMarkable Cloud and its renderer, so they need neither an account nor
network access, but do need the Python dependencies (`poetry install -E
pyfuse3`):

```
python rust/tests/compare_render.py         # draws documents with both versions, compares the pages
sudo PYTHON=python rust/tests/e2e.sh        # mounts the folder for real against the imitation cloud
```

The Python version and its tests (`poetry run pytest`) are kept in
`rmdrive/` and `tests/` for reference.

## Credits

- **Robert Schroll**, author of the original RMfuse, rmcl and rmrl, and their
  contributors.
- [rmrl](https://github.com/rschroll/rmrl) drew annotations in earlier versions;
  rM Drive still places old-format handwriting on PDF pages the way it worked
  out.
- [rmscene](https://github.com/ricklupton/rmscene) by Rick Lupton reads the
  current handwriting format. rM Drive's pen styles are adapted from
  [rmc](https://github.com/ricklupton/rmc), which took them from
  [maxio](https://github.com/lschwetlick/maxio).
- Typed text is set in [EB Garamond](https://github.com/octaviopardo/EBGaramond12)
  (headings) and [Noto Sans](https://notofonts.github.io/) (other text), and the
  welcome page in [Source Serif 4](https://github.com/adobe-fonts/source-serif),
  all under the SIL Open Font License; their licences are next to the fonts.
- rM Drive's reader for the current handwriting format follows rmscene's.
- [fuser](https://github.com/cberner/fuser) provides the filesystem,
  [lopdf](https://github.com/J-F-Liu/lopdf) the PDF handling,
  [resvg](https://github.com/linebender/resvg) draws SVG templates, and
  [ksni](https://github.com/iovxw/ksni) and [zbus](https://github.com/dbus2/zbus)
  the tray icon and notifications. The Python version used
  [jeepney](https://gitlab.com/takluyver/jeepney) for these.
- Other open-source projects that work with the reMarkable Cloud, such as
  [rmapi](https://github.com/ddvk/rmapi), document how its protocol works.

## Trademarks

reMarkable® is a registered trademark of reMarkable AS. rM Drive is not
affiliated with, or endorsed by, reMarkable AS. The use of "reMarkable" in
this work refers to the company's e-paper tablet product(s).

## License

Copyright 2020–2021 Robert Schroll, and contributors to this fork.

rM Drive is released under the MIT license. See [LICENSE.txt](LICENSE.txt) for
details.

## Disclaimer of warranty

rM Drive is provided without any warranty. Users accept the risk of damages,
including the loss of data on their local system, on their reMarkable
device, and in the reMarkable Cloud.

Parts of this fork were written with the help of AI, as described
[above](#rmdrive). It has been tested, but not as long or as widely as
software written and reviewed entirely by people. Keep backups of anything
important.

If it breaks, you get to keep both halves.

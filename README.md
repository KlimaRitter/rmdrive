<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/rmdrive-wortmarke-dunkel.gif">
    <img src="docs/brand/rmdrive-wortmarke-hell.gif" alt="rM Drive" width="440">
  </picture>
</h1>

**Your reMarkable Cloud as an ordinary folder on your Linux computer.**
Moving files to and from your tablet is as easy as with a USB stick.

<p align="center">
  <a href="docs/teaser.mp4"><img src="docs/teaser.gif" alt="A PDF is dragged into the reMarkable folder and appears on the tablet; handwriting written on the tablet appears in the folder as a PDF" width="800"></a>
  <br><sub>16 seconds · click for the video with sound</sub>
</p>

- **Upload:** drag a PDF or EPUB into the folder, and it's on your
  reMarkable the next time it syncs.
- **Download:** drag any document out of the folder, and you get a PDF with
  your handwriting, highlights and page templates drawn in.
- **Organise:** rename, move and delete documents and folders with any file
  manager or command-line tool.
- **Back up:** every document, with its handwriting, is saved to a local
  folder automatically.

rM Drive is a single program for x86_64 and ARM64 Linux, with a tray icon,
notifications and a setup page. It brings Robert Schroll's RMfuse back to
life on today's reMarkable Cloud (see [below](#where-this-project-comes-from)).

**Website:** [klimaritter.github.io/rmdrive](https://klimaritter.github.io/rmdrive/)
· **Manual:** [docs/manual.md](docs/manual.md)

## Installation

You need Linux with FUSE 3, and a reMarkable account with a tablet paired to
it. Then run:

```
curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash
```

The [installer](install.sh) installs FUSE 3 if it is missing (asking for your
password), downloads the ready-made `rmdrive` program to your home folder and
adds **rM Drive** to your app menu. Nothing else is needed; there is no
Python or library to install. An older Python installation of rM Drive or
RMfuse is replaced, keeping your login and settings.

**Updates** are offered in the tray menu and install with one click. To download the program by
hand or build it from source, see the [manual](docs/manual.md#installation).
To remove it again, see [Uninstalling](#uninstalling).

On **GNOME**, install the "AppIndicator and KStatusNotifierItem Support"
extension so the tray icon shows up; other desktops need nothing extra.

### Uninstalling

```
curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash -s -- --uninstall
```

This stops rM Drive and removes the program, the `rmdrive` command, the app
menu entry, start at login and the cache. Your backups in
`~/reMarkable-backup` and your login in `~/.config/rmdrive` are kept. To
remove the login too, run `rmdrive --logout` before uninstalling, or delete
`~/.config/rmdrive` afterwards.

## Usage

Start **rM Drive** from your app menu, or run:

```
rmdrive ~/reMarkable
```

Open **rM Drive** from the app menu. The first time, it walks you through a
short setup, including a one-time code from
<https://my.remarkable.com/device/desktop/connect>. Your documents then appear
in `~/reMarkable`. The same app holds everything else: status, how documents
look, backups, start at login, updates and your account. The tray icon opens
the folder, syncs, and opens the app with **Settings…**.

Useful commands:

| Command | What it does |
|---|---|
| `rmdrive --autostart on` | Mount `~/reMarkable` at every login (`off` undoes it) |
| `rmdrive --backup DIR` | Back up all documents once, without mounting |
| `rmdrive --logout` | Unmount and remove the saved login from this computer |
| `fusermount3 -u ~/reMarkable` | Unmount from a terminal |
| `rmdrive -v ~/reMarkable` | Run with a log in the terminal |

Documents can be shown as PDFs with handwriting (the default), as the
original files, or as complete reMarkable `.zip` files that you can copy
between folders or accounts. The [manual](docs/manual.md) covers these modes,
backups, settings, known limitations and troubleshooting.

<p align="center">
  <img src="docs/screenshots/files-grid.png" alt="GNOME Files showing the mounted remarkable folder as a grid: folders such as Books, Lectures and Notes, and documents with previews, including a notebook with handwriting on lined paper, a checklist with ticked boxes, a sketch on grid paper and an annotated article" width="760">
</p>

> [!NOTE]
> **This version was developed with AI assistance.** The new cloud client,
> the handwriting renderer, the desktop integration, the installer and the
> Rust rewrite were written largely by an AI coding assistant (Claude, by
> Anthropic), directed and tested by the maintainer of this fork on a real
> reMarkable account. The code is covered by an automated test suite, but it
> has not had the long real-world use the original RMfuse had. Keep backups of
> anything important, and please report problems.

## Reporting problems

Please open an [issue](https://github.com/KlimaRitter/rmdrive/issues/new/choose).
For a document that doesn't open or looks wrong, the app can write the report
for you (*Report a problem…* in the tray menu or the app's sidebar);
see the [manual](docs/manual.md#reporting-problems). If a document looks different from the tablet, the
[manual](docs/manual.md#reporting-problems) explains which three files to
attach so the difference can be measured exactly.

## Development

rM Drive is written in Rust and lives in `rust/`; see
[rust/README.md](rust/README.md) for how it is organised, and the
[manual](docs/manual.md#development) for the test setup.

```
cd rust
cargo test
cargo build --release
```

The earlier Python version is kept in `rmdrive/` and `tests/` for reference.

**Trying a pull request without building it:** every pull request gets a
test build a few minutes after each push, and its page says how to install
it:

```
curl -fsSL https://raw.githubusercontent.com/KlimaRitter/rmdrive/master/install.sh | bash -s -- --pr 38
```

Its version shows as, for example, `0.6.0-pr38`. To go back, run the
installer again without `--pr`, or install the update rM Drive offers. A test
build is removed once its pull request is closed.

## Where this project comes from

RMfuse was created by **Robert Schroll** in 2020–2021
([rschroll/rmfuse](https://github.com/rschroll/rmfuse)), together with its
companion libraries [rmcl](https://github.com/rschroll/rmcl) (for talking to
the reMarkable Cloud) and [rmrl](https://github.com/rschroll/rmrl) (for drawing
annotations). It received contributions from f3fora, Ben Rush, Erjan Kalybek
and others.

In 2023 reMarkable replaced the cloud interface that rmcl used, and the
original RMfuse stopped working. This repository, a fork by way of
[rickythewoof/rmfuse](https://github.com/rickythewoof/rmfuse), brings it back
to life on today's reMarkable Cloud, with its own sync client, a renderer for
the handwriting format of tablet software 3.0 and later, and the desktop
integration described above. The original design, the filesystem layer and
the ideas behind it are Robert Schroll's work.

The fork was renamed **rM Drive** to tell it apart from the original, whose
packages on PyPI and in the AUR no longer work. The `rmfuse` command still
works as another name for `rmdrive`.

## Credits

- **Robert Schroll**, author of the original RMfuse, rmcl and rmrl, and their
  contributors.
- [rmrl](https://github.com/rschroll/rmrl) drew annotations in earlier versions;
  rM Drive still places old-format handwriting on PDF pages the way it worked
  out.
- [rmscene](https://github.com/ricklupton/rmscene) by Rick Lupton, whose reader
  for the current handwriting format rM Drive's follows. The pen styles are
  adapted from [rmc](https://github.com/ricklupton/rmc), which took them from
  [maxio](https://github.com/lschwetlick/maxio).
- Typed text is set in [EB Garamond](https://github.com/octaviopardo/EBGaramond12)
  and [Noto Sans](https://notofonts.github.io/), under the SIL Open Font
  License; their licences are next to the fonts. The app window is made with
  [Slint](https://slint.dev), under its royalty-free license.
- [fuser](https://github.com/cberner/fuser), [lopdf](https://github.com/J-F-Liu/lopdf),
  [resvg](https://github.com/linebender/resvg), [ksni](https://github.com/iovxw/ksni)
  and [zbus](https://github.com/dbus2/zbus) provide the filesystem, PDF
  handling, SVG templates, tray icon and notifications.
- [rmapi](https://github.com/ddvk/rmapi) and other open-source projects
  document how the reMarkable Cloud protocol works.

## License

rM Drive is free software: you can redistribute it and/or modify it under the
terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version (`GPL-3.0-or-later`). See [LICENSE.txt](LICENSE.txt) for the full text.

rM Drive is based on RMfuse, Copyright 2020–2021 Robert Schroll, which was
released under the MIT license, and parts of its cloud code go back to rmapy,
Copyright 2019 Stijn Van Campenhout, also MIT. Those notices are kept in
[LICENSES/](LICENSES/), and the code taken from these projects remains
available under the MIT license as well. Everything added since, and rM Drive
as a whole, is under the GPL. Versions released before this change stay under
the MIT license.

rM Drive is provided without any warranty. Users accept the risk of damages,
including the loss of data on their local system, on their reMarkable
device, and in the reMarkable Cloud. Parts of it were written with the help of
AI, as described above; keep backups of anything important. If it breaks, you
get to keep both halves.

reMarkable® is a registered trademark of reMarkable AS. rM Drive is not
affiliated with, or endorsed by, reMarkable AS.

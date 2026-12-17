# Changelog

The version number lives in one place, `Cargo.toml`. To release, set it
there, move the notes below under a heading with the version and date, and
tag the commit (`v1.0.0`).

## Unreleased (planned as 1.0.0)

The first stable release of rM Drive, the successor of Robert Schroll's
RMfuse for today's reMarkable Cloud.

- **Your reMarkable Cloud as a folder**, with documents as PDFs that include
  your handwriting, or as the original files, the tablet's `.zip` or metadata
  (`.mode`). Copy PDFs and EPUBs in to upload them; rename, move and delete
  with any file manager.
- **Backups** of every document, with its handwriting, kept up to date in a
  local folder (off until you switch them on).
- **One app window** for setup, settings, backups and status, plus a tray
  icon (which can be hidden) and notifications. Uses the desktop's own title
  bar on GNOME.
- **Report a problem**: writes a GitHub issue for a document that doesn't
  open or looks wrong, with anonymised files to attach: hidden
  PDF and EPUB details, tablet ids, other document names, your user name and
  home folder are removed.
- **DOCX upload:** drag a Word document into the folder and it is converted
  to PDF with LibreOffice and uploaded like one. LibreOffice is an optional
  dependency: without it, rM Drive works as before and only `.docx` files
  are refused with a message.
- **Installer and updates**: one command installs a single ready-made program
  for x86_64 and ARM64 (glibc 2.28 or newer); updates are offered in the app,
  `--uninstall` removes it, and every pull request gets a test build
  (`--pr N`).
- **Rewritten in Rust**: about a third of the memory, mounts in milliseconds,
  draws handwriting about four times faster, and needs no Python or libfuse.
- Thumbnail makers and file indexers no longer make it download and draw
  documents in the background.
- Licensed under the GNU GPL v3 or later; the MIT notices of RMfuse and rmapy
  are kept in `LICENSES/`.

### Removed

- The Python version (`rmdrive/`, its tests and `pyproject.toml`). It is in the
  git history up to commit f19dbd7.
- Taking over installations from before the Rust version. The installer no
  longer replaces the old Python version or RMfuse, adds the `rmfuse` command
  or reads `RMFUSE_*` settings. The app no longer moves settings, start at
  login, the app menu entry or the folder over from RMfuse, reads the old
  rmcl login, renames `.rmfuse-backup.json`, or looks for templates in the
  `rmfuse` and `rmrl` folders.
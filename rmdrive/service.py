# This file is part of rM Drive and is distributed under the MIT license.

"""Starting rM Drive at login, as a systemd user service."""

import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

from .xdgdirs import xdg_config_home, xdg_data_home

UNIT_NAME = 'rmdrive.service'


def unit_path():
    return xdg_config_home() / 'systemd' / 'user' / UNIT_NAME


def appimage():
    """The AppImage this rM Drive runs from, or None."""
    path = os.environ.get('APPIMAGE')
    return path if path and os.path.isfile(path) else None


def _quote(path):
    # Both desktop entries and systemd units split commands at spaces
    return f'"{path}"' if any(c.isspace() for c in path) else path


def _rmdrive_command():
    """The command that runs this rM Drive: the AppImage it runs from, or else
    the stable link that the installer puts in ~/.local/bin."""
    if appimage():
        return _quote(appimage())
    link = Path.home() / '.local' / 'bin' / 'rmdrive'
    if link.exists():
        return str(link)
    found = shutil.which('rmdrive')
    if found:
        return found
    return f'{sys.executable} -m rmdrive.fuse'


def unit_text(mountpoint):
    mountpoint = str(Path(mountpoint).expanduser().resolve())
    fusermount = shutil.which('fusermount3') or shutil.which('fusermount') or 'fusermount3'
    return f"""[Unit]
Description=rM Drive: reMarkable Cloud as a folder
Documentation=https://github.com/KlimaRitter/rmdrive
After=graphical-session.target network-online.target
PartOf=graphical-session.target

[Service]
Type=simple
ExecStartPre=-{fusermount} -uz "{mountpoint}"
ExecStartPre=/usr/bin/mkdir -p "{mountpoint}"
ExecStart={_rmdrive_command()} -v "{mountpoint}"
ExecStopPost=-{fusermount} -uz "{mountpoint}"
Restart=on-failure
RestartSec=10

[Install]
WantedBy=graphical-session.target
"""


def _systemctl(*args):
    result = subprocess.run(['systemctl', '--user', *args], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError((result.stderr or result.stdout).strip()
                           or f'systemctl {" ".join(args)} failed')
    return result.stdout


def is_enabled():
    if not unit_path().exists():
        return False
    result = subprocess.run(['systemctl', '--user', 'is-enabled', UNIT_NAME],
                            capture_output=True, text=True)
    return result.stdout.strip() == 'enabled'


def enable(mountpoint, start=False):
    """Install the unit and enable it.  With `start`, also start it now."""
    path = unit_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(unit_text(mountpoint))
    _systemctl('daemon-reload')
    _systemctl('enable', *(['--now'] if start else []), UNIT_NAME)


def disable(stop=False):
    if not unit_path().exists():
        return
    _systemctl('disable', *(['--now'] if stop else []), UNIT_NAME)


def running_under_systemd():
    """True if this process is the rmdrive service itself (or the rmfuse one,
    from before the rename)."""
    if os.environ.get('INVOCATION_ID') is None:
        return False
    cgroup = Path(f'/proc/{os.getpid()}/cgroup').read_text(errors='ignore')
    return 'rmdrive.service' in cgroup or 'rmfuse.service' in cgroup


# App menu entry ---------------------------------------------------------------

DESKTOP_FILE = 'rmdrive.desktop'
ICON_SOURCE = Path(__file__).parent / 'icons' / 'rmdrive.svg'


def desktop_entry_path():
    return xdg_data_home() / 'applications' / DESKTOP_FILE


def icon_path():
    return xdg_data_home() / 'icons' / 'hicolor' / 'scalable' / 'apps' / 'rmdrive.svg'


# Words that find rM Drive in the desktop's app search (GNOME, KDE, ...)
KEYWORDS = ['remarkable', 'rm', 'rmdrive', 'rmfuse', 'rm drive', 'tablet', 'e-ink', 'eink', 'paper', 'notes',
            'notebook', 'handwriting', 'annotations', 'pdf', 'epub', 'ebook', 'cloud', 'sync', 'backup',
            'files', 'folder', 'drive', 'upload', 'download']
KEYWORDS_DE = ['remarkable', 'rm', 'rmdrive', 'rmfuse', 'rm drive', 'Tablet', 'E-Ink', 'Papier', 'Notizen',
               'Notizbuch', 'Handschrift', 'Anmerkungen', 'PDF', 'EPUB', 'E-Book', 'Cloud', 'Synchronisieren',
               'Sicherung', 'Backup', 'Dateien', 'Ordner', 'Laufwerk', 'Hochladen', 'Herunterladen']


def desktop_entry_text():
    return f"""[Desktop Entry]
Type=Application
Name=rM Drive
GenericName=reMarkable Cloud
GenericName[de]=reMarkable-Cloud
Comment=Open the files in your reMarkable Cloud as a folder
Comment[de]=Die Dateien deiner reMarkable-Cloud als Ordner öffnen
Exec={_rmdrive_command()} --launch
Icon=rmdrive
Terminal=false
Categories=Utility;FileTools;
Keywords={';'.join(KEYWORDS)};
Keywords[de]={';'.join(KEYWORDS_DE)};
StartupNotify=false
X-GNOME-UsesNotifications=true
"""


def _refresh_menus():
    for cmd in (['update-desktop-database', str(desktop_entry_path().parent)],
                ['gtk-update-icon-cache', '-f', '-t', str(xdg_data_home() / 'icons' / 'hicolor')]):
        if shutil.which(cmd[0]):
            subprocess.run(cmd, capture_output=True)


def install_menu_entry():
    entry, icon = desktop_entry_path(), icon_path()
    entry.parent.mkdir(parents=True, exist_ok=True)
    icon.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(ICON_SOURCE, icon)
    entry.write_text(desktop_entry_text())
    _refresh_menus()
    return entry


def remove_menu_entry():
    for path in (desktop_entry_path(), icon_path()):
        try:
            path.unlink()
        except FileNotFoundError:
            pass
    _refresh_menus()


def sync_appimage(first_run):
    """When running from an AppImage, which may have been moved or replaced
    by a newer one, point the app menu entry and the start at login to it.
    The first time, also add rM Drive to the app menu."""
    if appimage() is None:
        return
    entry = desktop_entry_path()
    if first_run or (entry.exists() and entry.read_text() != desktop_entry_text()):
        install_menu_entry()
    unit = unit_path()
    if unit.exists():
        text = unit.read_text()
        start = re.search(r'^ExecStart=.* -v "(.*)"$', text, re.MULTILINE)
        if start and text != unit_text(start.group(1)):
            unit.write_text(unit_text(start.group(1)))
            _systemctl('daemon-reload')

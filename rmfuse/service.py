# This file is part of RMfuse and is distributed under the MIT license.

"""Starting RMfuse at login, as a systemd user service."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

from xdg import xdg_config_home

UNIT_NAME = 'rmfuse.service'


def unit_path():
    return xdg_config_home() / 'systemd' / 'user' / UNIT_NAME


def _rmfuse_command():
    """The command that runs this RMfuse, preferring the stable link that the
    installer puts in ~/.local/bin."""
    link = Path.home() / '.local' / 'bin' / 'rmfuse'
    if link.exists():
        return str(link)
    found = shutil.which('rmfuse')
    if found:
        return found
    return f'{sys.executable} -m rmfuse.fuse'


def unit_text(mountpoint, mode=None):
    mountpoint = str(Path(mountpoint).expanduser().resolve())
    mode_arg = f' -m {mode}' if mode else ''
    fusermount = shutil.which('fusermount3') or shutil.which('fusermount') or 'fusermount3'
    return f"""[Unit]
Description=RMfuse: reMarkable Cloud as a folder
Documentation=https://github.com/rschroll/rmfuse
After=graphical-session.target network-online.target
PartOf=graphical-session.target

[Service]
Type=simple
ExecStartPre=-{fusermount} -uz "{mountpoint}"
ExecStartPre=/usr/bin/mkdir -p "{mountpoint}"
ExecStart={_rmfuse_command()} -v{mode_arg} "{mountpoint}"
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


def enable(mountpoint, mode=None, start=False):
    """Install the unit and enable it.  With `start`, also start it now."""
    path = unit_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(unit_text(mountpoint, mode))
    _systemctl('daemon-reload')
    _systemctl('enable', *(['--now'] if start else []), UNIT_NAME)


def disable(stop=False):
    if not unit_path().exists():
        return
    _systemctl('disable', *(['--now'] if stop else []), UNIT_NAME)


def running_under_systemd():
    """True if this process is the rmfuse service itself."""
    return os.environ.get('INVOCATION_ID') is not None and \
        'rmfuse.service' in Path(f'/proc/{os.getpid()}/cgroup').read_text(errors='ignore')


# App menu entry ---------------------------------------------------------------

DESKTOP_FILE = 'rmfuse.desktop'
ICON_SOURCE = Path(__file__).parent / 'icons' / 'rmfuse.svg'


def _data_home():
    return Path(os.environ.get('XDG_DATA_HOME') or Path.home() / '.local' / 'share')


def desktop_entry_path():
    return _data_home() / 'applications' / DESKTOP_FILE


def icon_path():
    return _data_home() / 'icons' / 'hicolor' / 'scalable' / 'apps' / 'rmfuse.svg'


def desktop_entry_text():
    return f"""[Desktop Entry]
Type=Application
Name=reMarkable Cloud
GenericName=reMarkable files
Comment=Open the files in your reMarkable Cloud as a folder
Exec={_rmfuse_command()} --launch
Icon=rmfuse
Terminal=false
Categories=Utility;FileTools;
Keywords=remarkable;tablet;pdf;cloud;rmfuse;
StartupNotify=false
"""


def _refresh_menus():
    for cmd in (['update-desktop-database', str(desktop_entry_path().parent)],
                ['gtk-update-icon-cache', '-f', '-t', str(_data_home() / 'icons' / 'hicolor')]):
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

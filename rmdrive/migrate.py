# This file is part of rM Drive and is distributed under the MIT license.

"""Moving an installation over from RMfuse, rM Drive's former name.

Run at every start (it only does something once): the login and settings
move from ~/.config/rmfuse to ~/.config/rmdrive, start at login and the app
menu entry are switched to the new names, and the old cache is removed.
Backups stay where they are; their list of contents is renamed when it is
next read.
"""

import logging
import os
import shutil
import subprocess
from pathlib import Path

from xdg import xdg_cache_home, xdg_config_home

log = logging.getLogger(__name__)

OLD = 'rmfuse'
NEW = 'rmdrive'
OLD_UNIT = 'rmfuse.service'
OLD_MOUNTPOINT = '~/remarkable'    # RMfuse's default
NEW_MOUNTPOINT = '~/reMarkable'


def _data_home():
    return Path(os.environ.get('XDG_DATA_HOME') or Path.home() / '.local' / 'share')


def move_settings():
    """~/.config/rmfuse -> ~/.config/rmdrive.  Returns True if moved."""
    old, new = xdg_config_home() / OLD, xdg_config_home() / NEW
    if not old.is_dir() or new.exists():
        return False
    try:
        old.rename(new)
    except OSError:
        shutil.copytree(old, new)
        shutil.rmtree(old, ignore_errors=True)
    log.info(f'Moved settings from {old} to {new}')
    return True


def remove_old_cache():
    old = xdg_cache_home() / OLD
    if old.is_dir():
        shutil.rmtree(old, ignore_errors=True)
        log.info(f'Removed the old cache {old}')


def _old_unit_path():
    return xdg_config_home() / 'systemd' / 'user' / OLD_UNIT


def old_mountpoint():
    """The folder the old service mounted, read from its unit file."""
    try:
        text = _old_unit_path().read_text()
    except OSError:
        return None
    for line in text.splitlines():
        if line.startswith('ExecStart=') and ' -v ' in line:
            return line.split(' -v ', 1)[1].strip().strip('"')
    return None


def _old_service_running():
    """The old service is running (perhaps this very process, or about to be
    restarted by an update from the old version)."""
    return subprocess.run(['systemctl', '--user', 'is-active', '--quiet', OLD_UNIT],
                          capture_output=True).returncode == 0


def switch_autostart(default_mountpoint):
    """Replace the old service with the new one, enabled if the old one was.
    Nothing is started or stopped: the running copy may be the old service."""
    from . import service
    path = _old_unit_path()
    if not path.exists():
        return False
    enabled = subprocess.run(['systemctl', '--user', 'is-enabled', OLD_UNIT],
                             capture_output=True, text=True).stdout.strip() == 'enabled'
    mountpoint = old_mountpoint() or default_mountpoint
    if os.path.expanduser(mountpoint) == os.path.expanduser(OLD_MOUNTPOINT):
        # The old default; the new one shows as "reMarkable" in file managers
        mountpoint = os.path.expanduser(NEW_MOUNTPOINT)
    try:
        if enabled:
            service.enable(mountpoint)
            subprocess.run(['systemctl', '--user', 'disable', OLD_UNIT], capture_output=True)
        if _old_service_running():
            # It may be restarted (an update from the old version does), so
            # it keeps its file until it no longer runs, at the next login.
            return True
        path.unlink()
        subprocess.run(['systemctl', '--user', 'daemon-reload'], capture_output=True)
    except (OSError, RuntimeError) as error:
        log.warning(f'Could not switch start at login to rM Drive: {error}')
        return False
    log.info('Start at login now uses rmdrive.service')
    return True


def switch_menu_entry():
    from . import service
    old_entry = _data_home() / 'applications' / f'{OLD}.desktop'
    if not old_entry.exists():
        return False
    old_entry.unlink()
    for icon in (_data_home() / 'icons' / 'hicolor' / 'scalable' / 'apps' / f'{OLD}.svg',):
        try:
            icon.unlink()
        except OSError:
            pass
    try:
        service.install_menu_entry()
    except OSError as error:
        log.warning(f'Could not add rM Drive to the app menu: {error}')
    return True


def remove_old_mountpoint():
    """Remove the old default folder, ~/remarkable, if it is empty and
    nothing is mounted there (the new default is ~/reMarkable)."""
    from .config import get_config
    old = Path(os.path.expanduser(OLD_MOUNTPOINT))
    chosen = get_config('mount')['mountpoint']
    if chosen and Path(os.path.expanduser(chosen)) == old:
        return False   # Chosen in the settings; keep using it
    try:
        if old.is_dir() and not os.path.ismount(old) and not any(old.iterdir()):
            old.rmdir()
            return True
    except OSError:
        pass
    return False


def migrate(default_mountpoint=NEW_MOUNTPOINT):
    """Move everything over from RMfuse.  Safe to call at every start."""
    try:
        move_settings()
        remove_old_cache()
        switch_autostart(os.path.expanduser(default_mountpoint))
        switch_menu_entry()
        remove_old_mountpoint()
    except Exception:
        log.exception('Could not move everything over from RMfuse')

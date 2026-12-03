# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""The settings offered in the welcome and setup screens.

The welcome page (in the browser) reads and changes settings through
`Preferences`, which saves them in config.ini and applies them to the
running rM Drive straight away.
"""

import logging
import os
import shutil
from pathlib import Path

import trio

from .config import FSMode, get_config, set_option
from .status import status

log = logging.getLogger(__name__)

MODES = [
    ('annot', 'PDF with handwriting',
     'Every document is a PDF with your handwriting drawn in. Best for reading, '
     'printing and sharing.'),
    ('orig', 'Original files',
     'PDFs and EPUBs exactly as you uploaded them, without handwriting; '
     'notebooks still appear as PDFs.'),
    ('raw', 'reMarkable files (.zip)',
     'Each document as a .zip of everything the tablet stores. For copying whole '
     'documents, handwriting and all, between folders or accounts.'),
]
REFRESH_CHOICES = [(30, 'Every 30 seconds'), (60, 'Every minute'),
                   (300, 'Every 5 minutes'), (900, 'Every 15 minutes'),
                   (0, 'Only when I choose Sync now')]


def refresh_seconds():
    """How long to wait between checks of the cloud, or None for never."""
    seconds = get_config('mount')['refresh_seconds']
    return max(seconds, 30) if seconds > 0 else None


def ago(stamp):
    from .desktop import ago as desktop_ago
    return desktop_ago(stamp)


class Preferences:

    def __init__(self, fs=None, mountpoint=None, backups=None):
        """`fs` is the running filesystem (to change its mode); `backups` an
        object with `enabled`, `set_enabled(on, quiet)` and `folder_changed()`."""
        self.fs = fs
        self.mountpoint = mountpoint
        self.backups = backups

    def current(self):
        from . import backup, service
        from .fuse import VERSION
        last = backup.last_backup()
        mode = get_config('mount')['mode']
        return {
            'mode': str(mode),
            'mountpoint': str(self.mountpoint or ''),
            'backup_auto': bool(self.backups.enabled if self.backups
                                else get_config('backup')['auto']),
            'backup_folder': str(backup.default_folder()),
            'last_backup': f'Last backup {ago(last)}' if last else 'No backup yet',
            'autostart': bool(service.is_enabled()),
            'autostart_available': bool(shutil.which('systemctl')),
            'refresh_seconds': get_config('mount')['refresh_seconds'],
            'check_updates': bool(get_config('updates')['check']),
            'version': VERSION,
        }

    async def apply(self, changes):
        """Save and apply `changes` (a dict like the one current() returns).
        Unknown or read-only keys are ignored.  Returns current()."""
        from . import service
        if 'mode' in changes:
            mode = FSMode(str(changes['mode']))
            if mode in (FSMode.annot, FSMode.orig, FSMode.raw):
                set_option('mount', 'mode', mode.value)
                if self.fs is not None:
                    self.fs.mode = mode
        if 'refresh_seconds' in changes:
            seconds = int(changes['refresh_seconds'])
            set_option('mount', 'refresh_seconds', 0 if seconds <= 0 else max(seconds, 30))
        if 'check_updates' in changes:
            set_option('updates', 'check', bool(changes['check_updates']))
        if changes.get('backup_folder'):
            folder = Path(os.path.expanduser(str(changes['backup_folder']).strip()))
            if not folder.is_absolute():
                raise ValueError('The backup folder must be a full path, like /home/you/backup')
            if str(folder) != str(self._backup_folder()):
                set_option('backup', 'folder', str(folder))
                if self.backups:
                    self.backups.folder_changed()
        if 'backup_auto' in changes:
            on = bool(changes['backup_auto'])
            if self.backups:
                if on != self.backups.enabled:
                    self.backups.set_enabled(on, quiet=True)
            else:
                set_option('backup', 'auto', on)
        if 'autostart' in changes:
            on = bool(changes['autostart'])
            if on != service.is_enabled():
                if on:
                    await trio.to_thread.run_sync(service.enable, self.mountpoint)
                else:
                    await trio.to_thread.run_sync(service.disable)
        set_option('welcome', 'shown', True)
        status._changed()  # Show the new settings in the tray menu
        return self.current()

    @staticmethod
    def _backup_folder():
        from . import backup
        return backup.default_folder()


def first_run():
    """True until the welcome screen has been shown once."""
    return not get_config('welcome')['shown']


def mark_shown():
    try:
        set_option('welcome', 'shown', True)
    except OSError as error:
        log.warning(f'Could not save settings: {error}')


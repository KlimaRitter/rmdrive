# Original RMfuse code: Copyright 2021 Robert Schroll, MIT license
# (see LICENSES/MIT-RMfuse.txt).
# Changes: Copyright 2025-2026 the rM Drive contributors.
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Storage for authentication tokens."""

import json
import logging
import os
from pathlib import Path

from ..xdgdirs import xdg_config_home

log = logging.getLogger(__name__)


def config_file():
    override = os.environ.get('RMDRIVE_AUTH_FILE')
    if override:
        return Path(override)
    return xdg_config_home() / 'rmdrive' / 'auth.json'


# Where rmcl, which the original RMfuse used, kept its tokens
LEGACY_CONFIG_FILE = xdg_config_home() / 'rmcl' / 'config.json'


class Config(dict):

    def __init__(self, path=None):
        super().__init__()
        self.path = Path(path) if path else config_file()
        if self.path.exists():
            try:
                super().update(json.loads(self.path.read_text()))
            except (OSError, ValueError) as error:
                log.warning(f'Could not read {self.path}: {error}')
        elif path is None and LEGACY_CONFIG_FILE.exists():
            # Reuse the device registration from rmcl, if there is one.
            try:
                legacy = json.loads(LEGACY_CONFIG_FILE.read_text())
            except (OSError, ValueError):
                legacy = {}
            if legacy.get('devicetoken'):
                log.info(f'Using device token from {LEGACY_CONFIG_FILE}')
                super().__setitem__('devicetoken', legacy['devicetoken'])

    def _save(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        # Tokens grant access to the account; keep them private.
        fd = os.open(self.path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, 'w') as fout:
            json.dump(self, fout, indent=2)

    def __setitem__(self, key, value):
        super().__setitem__(key, value)
        self._save()

    def update(self, other):
        super().update(other)
        self._save()

    def __delitem__(self, key):
        super().__delitem__(key)
        self._save()


def forget_login():
    """Delete the saved login (and any old rmcl login we would pick up again).
    Returns the files changed."""
    changed = []
    path = config_file()
    if path.exists():
        path.unlink()
        changed.append(path)
    if LEGACY_CONFIG_FILE.exists():
        try:
            legacy = json.loads(LEGACY_CONFIG_FILE.read_text())
        except (OSError, ValueError):
            legacy = None
        if isinstance(legacy, dict) and any(k in legacy for k in ('devicetoken', 'usertoken')):
            for key in ('devicetoken', 'usertoken', 'usertoken-timestamp'):
                legacy.pop(key, None)
            LEGACY_CONFIG_FILE.write_text(json.dumps(legacy, indent=2))
            changed.append(LEGACY_CONFIG_FILE)
    return changed

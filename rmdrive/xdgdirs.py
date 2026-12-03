# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Base directories from the XDG Base Directory spec."""

import os
from pathlib import Path


def _base(variable, default):
    value = os.environ.get(variable)
    # The spec says relative paths are invalid and should be ignored
    if value and os.path.isabs(value):
        return Path(value)
    return Path.home() / default


def xdg_config_home():
    return _base('XDG_CONFIG_HOME', '.config')


def xdg_cache_home():
    return _base('XDG_CACHE_HOME', '.cache')


def xdg_data_home():
    return _base('XDG_DATA_HOME', '.local/share')

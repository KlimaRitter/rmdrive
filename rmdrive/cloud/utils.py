# Original RMfuse code: Copyright 2020-2021 Robert Schroll, MIT license
# (see LICENSES/MIT-RMfuse.txt).
# Changes: Copyright 2025-2026 the rM Drive contributors.
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

import datetime


def now():
    return datetime.datetime.now(datetime.timezone.utc)


def from_ms(value):
    """Convert a millisecond timestamp (as found in .metadata files) to a datetime"""
    try:
        return datetime.datetime.fromtimestamp(int(value) / 1000, datetime.timezone.utc)
    except (TypeError, ValueError, OverflowError, OSError):
        return datetime.datetime.fromtimestamp(0, datetime.timezone.utc)


def to_ms(dt):
    return str(int(dt.timestamp() * 1000))

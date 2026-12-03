# Original RMfuse code: Copyright 2020-2021 Robert Schroll, MIT license
# (see LICENSES/MIT-RMfuse.txt).
# Changes: Copyright 2025-2026 the rM Drive contributors.
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""On-disk cache.

Blobs in the reMarkable Cloud are addressed by the hash of their contents,
so a cached blob never goes stale.  Small blobs (indices and metadata) are
kept here so that listing the cloud does not re-download them every time.
"""

import logging
import os
import sqlite3

from ..xdgdirs import xdg_cache_home

log = logging.getLogger(__name__)

_conn = None


def cache_file():
    override = os.environ.get('RMDRIVE_CACHE_FILE')
    if override:
        return override
    return str(xdg_cache_home() / 'rmdrive' / 'cache.db')


def _get_conn():
    global _conn
    if _conn is not None:
        return _conn

    path = cache_file()
    if path != ':memory:':
        os.makedirs(os.path.dirname(path), exist_ok=True)
    # Rendering and backups use the cache from worker threads
    _conn = sqlite3.connect(path, check_same_thread=False)
    _conn.execute('CREATE TABLE IF NOT EXISTS blobs (hash TEXT PRIMARY KEY, data BLOB)')
    _conn.execute('''CREATE TABLE IF NOT EXISTS properties
                     (key TEXT, property TEXT, value BLOB, UNIQUE(key, property))''')
    _conn.commit()
    return _conn


def reset():
    """Close the connection, so that the next use reopens (for tests)."""
    global _conn
    if _conn is not None:
        _conn.close()
    _conn = None


def get_blob(hash_):
    try:
        row = _get_conn().execute('SELECT data FROM blobs WHERE hash=?', (hash_,)).fetchone()
    except sqlite3.Error as error:
        log.warning(f'Cache read failed: {error}')
        return None
    return bytes(row[0]) if row else None


def set_blob(hash_, data):
    try:
        conn = _get_conn()
        conn.execute('INSERT OR REPLACE INTO blobs VALUES (?, ?)', (hash_, data))
        conn.commit()
    except sqlite3.Error as error:
        log.warning(f'Cache write failed: {error}')


def get_property(key, property_):
    try:
        row = _get_conn().execute('SELECT value FROM properties WHERE key=? AND property=?',
                                  (key, property_)).fetchone()
    except sqlite3.Error as error:
        log.warning(f'Cache read failed: {error}')
        return None
    return row[0] if row else None


def set_property(key, property_, value):
    try:
        conn = _get_conn()
        conn.execute('INSERT OR REPLACE INTO properties VALUES (?, ?, ?)',
                     (key, property_, value))
        conn.commit()
    except sqlite3.Error as error:
        log.warning(f'Cache write failed: {error}')


def clear():
    """Delete the cache, which holds document names and other metadata."""
    reset()
    path = cache_file()
    if path != ':memory:' and os.path.exists(path):
        os.remove(path)
        return path
    return None

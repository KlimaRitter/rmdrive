# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Prepared documents (rendered PDFs, downloads, raw zips) kept on disk.

Each file is named after a key built from the document's hash, which changes
whenever anything in the document changes, plus the mode and rendering
settings.  A stale copy can therefore never be returned: it simply stops
being found.  The least recently used files are removed to keep the folder
under its size limit.
"""

import hashlib
import json
import logging
import os
import shutil
import tempfile
from pathlib import Path

from .xdgdirs import xdg_cache_home

log = logging.getLogger(__name__)


def cache_dir():
    override = os.environ.get('RMDRIVE_RENDER_CACHE')
    if override:
        return Path(override)
    return xdg_cache_home() / 'rmdrive' / 'rendered'


def make_key(doc_hash, mode, settings=None):
    if not doc_hash:
        return None
    text = json.dumps([doc_hash, str(mode), settings or {}], sort_keys=True)
    return hashlib.sha256(text.encode('utf-8')).hexdigest()


def _path(key):
    return cache_dir() / f'{key}.bin'


def get(key):
    """The cached bytes for `key`, or None."""
    if key is None:
        return None
    path = _path(key)
    try:
        data = path.read_bytes()
    except OSError:
        return None
    try:
        os.utime(path)  # Mark as recently used
    except OSError:
        pass
    return data


def put(key, data, max_bytes):
    """Store `data` under `key`, then trim the cache to `max_bytes`."""
    if key is None or max_bytes <= 0 or len(data) > max_bytes:
        return
    folder = cache_dir()
    try:
        folder.mkdir(parents=True, exist_ok=True)
        fd, tmp = tempfile.mkstemp(dir=folder, suffix='.tmp')
        with os.fdopen(fd, 'wb') as fout:
            fout.write(data)
        os.replace(tmp, _path(key))
    except OSError as error:
        log.warning(f'Could not save to the document cache: {error}')
        return
    prune(max_bytes)


def prune(max_bytes):
    """Delete the least recently used files until the cache fits."""
    try:
        entries = []
        for path in cache_dir().glob('*.bin'):
            st = path.stat()
            entries.append((st.st_mtime, st.st_size, path))
    except OSError:
        return
    total = sum(size for _, size, _ in entries)
    for _, size, path in sorted(entries):
        if total <= max_bytes:
            break
        try:
            path.unlink()
            total -= size
        except OSError:
            pass


def clear():
    """Delete the whole cache.  Returns the folder if it existed."""
    folder = cache_dir()
    if folder.exists():
        shutil.rmtree(folder, ignore_errors=True)
        return folder
    return None

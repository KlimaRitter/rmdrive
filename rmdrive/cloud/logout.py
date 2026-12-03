# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Logging this computer out of the reMarkable Cloud."""

from . import api, cache, items
from .config import forget_login

REMINDER = ('This computer stays listed among your devices on my.remarkable.com '
            'until you remove it there.')


def logout():
    """Forget the login and the cached file list.  Returns the files removed."""
    removed = forget_login()
    cached = cache.clear()
    if cached:
        removed.append(cached)
    from .. import rendercache
    documents = rendercache.clear()
    if documents:
        removed.append(documents)
    api.set_client(None)
    items.reset_tree()
    return removed

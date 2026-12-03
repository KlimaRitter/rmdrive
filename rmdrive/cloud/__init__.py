# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""A client for the reMarkable Cloud, using its current sync protocol."""

from .api import get_client, get_client_s
from .items import Document, Folder, Item, invalidate_cache

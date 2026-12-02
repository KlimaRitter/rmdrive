# This file is part of rM Drive and is distributed under the MIT license.

"""A client for the reMarkable Cloud, using its current sync protocol."""

from .api import get_client, get_client_s
from .items import Document, Folder, Item, invalidate_cache

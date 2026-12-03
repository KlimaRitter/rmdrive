# Original RMfuse code: Copyright 2020-2021 Robert Schroll, MIT license
# (see LICENSES/MIT-RMfuse.txt).
# Changes: Copyright 2025-2026 the rM Drive contributors.
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

import datetime
import enum
import os

# Authentication.  Device tokens are long-lived and obtained once from a
# one-time code; user tokens are short-lived and renewed from the device token.
AUTH_HOST = os.environ.get('RMDRIVE_AUTH_HOST',
                           'https://webapp-prod.cloud.remarkable.engineering')
DEVICE_TOKEN_URL = f'{AUTH_HOST}/token/json/2/device/new'
USER_TOKEN_URL = f'{AUTH_HOST}/token/json/2/user/new'
DEVICE_REGISTER_URL = 'https://my.remarkable.com/device/desktop/connect'
DEVICE_DESC = 'desktop-linux'

# Document storage, using the reMarkable "sync v3" protocol
SYNC_HOST = os.environ.get('RMDRIVE_SYNC_HOST', 'https://internal.cloud.remarkable.com')

USER_AGENT = 'rmdrive <https://github.com/KlimaRitter/rmdrive>'
# Fallback lifetime of a user token, if its expiry can't be read from it
USER_TOKEN_VALIDITY = 60 * 60
FILE_LIST_VALIDITY = datetime.timedelta(minutes=1)
# How many requests to make to the cloud at once
MAX_CONCURRENT_REQUESTS = 8
# Blobs at most this large are cached on disk (indices, metadata, content)
MAX_CACHED_BLOB = 256 * 1024

ROOT_ID = ''
TRASH_ID = 'trash'

# Entry types in index files
DOC_ENTRY_TYPE = '80000000'
FILE_ENTRY_TYPE = '0'


class FileType(enum.Enum):
    pdf = 'pdf'
    epub = 'epub'
    notes = 'notes'
    unknown = 'unknown'

    def __str__(self):
        return self.name

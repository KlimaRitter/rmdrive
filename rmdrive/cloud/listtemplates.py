# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""List the page templates stored in the reMarkable Cloud.

Usage: python -m rmdrive.cloud.listtemplates

Only reads from the cloud.  For each template it prints its name and the
files it is made of, with their sizes, and the start of its description
file, so we can see what the cloud holds.
"""

import json
import sys

import trio

from . import api
from .index import parse_index


async def main():
    client = await api.get_client(allow_prompt=False)
    root_hash, _, _ = await client.get_root()
    _, entries = parse_index(await client.get_blob(root_hash, list(api.ROOT_INDEX_NAMES)))
    found = 0
    for entry in entries:
        _, files = parse_index(await client.get_blob(entry.hash, f'{entry.id}.docSchema', True))
        meta_file = next((f for f in files if f.id.endswith('.metadata')), None)
        if meta_file is None:
            continue
        metadata = json.loads(await client.get_blob(meta_file.hash, meta_file.id, True))
        if metadata.get('type') != 'TemplateType':
            continue
        found += 1
        print(f"\nTemplate {found}: {metadata.get('visibleName')!r}"
              f"{' (deleted)' if metadata.get('deleted') else ''}")
        print('  metadata:', {k: v for k, v in metadata.items()
                              if k not in ('visibleName', 'lastModified', 'createdTime')})
        for f in files:
            print(f'  file: {f.id.split(".", 1)[-1] if "." in f.id else f.id}  ({f.size} bytes)')
            if not f.id.endswith('.metadata') and f.size < 200_000:
                data = await client.get_blob(f.hash, f.id)
                print('    starts with:', data[:300].decode('utf-8', 'replace').replace('\n', ' '))
    print(f'\n{found} template(s) in the cloud, out of {len(entries)} items.')


if __name__ == '__main__':
    try:
        trio.run(main)
    except Exception as error:
        sys.exit(f'Error: {error}')

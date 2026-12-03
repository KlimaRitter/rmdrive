# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Check how the cloud addresses index files, before uploading anything.

Usage: python -m rmdrive.cloud.checkhash

Reads (never writes) the root index and a few document indices, and reports
whether each is stored under the hash of its text or under the hash of its
entries, which is what rM Drive computes when uploading.  Prints only hashes
and counts, no document names.
"""

import sys

import trio

from . import api
from .index import blob_hash, index_hash, parse_index


async def main():
    client = await api.get_client(allow_prompt=False)
    root_hash, generation, schema = await client.get_root()
    print(f'Root: generation {generation}, schema {schema}')
    data = await client.get_blob(root_hash, list(api.ROOT_INDEX_NAMES))
    results = [check('root index', root_hash, data, client.root_filename)]
    _, entries = parse_index(data)
    for entry in entries[:8]:
        doc = await client.get_blob(entry.hash, f'{entry.id}.docSchema')
        results.append(check(f'document index ({entry.subfiles} files)', entry.hash, doc))
    print()
    if all(r == 'entries' for r in results):
        print('RESULT: entries-hash everywhere; uploads will match what rM Drive computes.')
    elif all(r == 'text' for r in results):
        print('RESULT: text-hash everywhere; rM Drive needs a change before uploading.')
    else:
        print(f'RESULT: mixed ({results}); please send this output.')


def check(label, hash_, data, name=None):
    schema, entries = parse_index(data)
    by_text = blob_hash(data) == hash_
    by_entries = index_hash(entries) == hash_
    kind = 'text' if by_text else 'entries' if by_entries else 'neither'
    extra = f', named {name!r}' if name else ''
    print(f'{label}: schema {schema}{extra}, hash of text: {by_text}, '
          f'hash of entries: {by_entries}')
    return kind


if __name__ == '__main__':
    try:
        trio.run(main)
    except Exception as error:
        sys.exit(f'Error: {error}')

# Copyright 2025 rM Drive contributors
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Index files of the reMarkable sync protocol.

The cloud stores everything as content-addressed blobs.  The root of the
tree is an index listing one entry per document or folder, each pointing
to another index that lists the files making up that item (`.metadata`,
`.content`, `.pdf`, one `.rm` file per annotated page, ...).

An index is a text file.  Schema 3 looks like

    3
    <hash>:<type>:<id>:<subfiles>:<size>
    ...

Schema 4 adds a summary line after the version:

    4
    0:<id>:<number of entries>:<total size>
    <hash>:<type>:<id>:<subfiles>:<size>
    ...

where <id> is "." for the root index.
"""

from dataclasses import dataclass
import hashlib
from typing import List

from .const import DOC_ENTRY_TYPE, FILE_ENTRY_TYPE


class IndexFormatError(ValueError):
    pass


@dataclass
class Entry:
    hash: str
    type: str
    id: str
    subfiles: int
    size: int

    def line(self):
        return f'{self.hash}:{self.type}:{self.id}:{self.subfiles}:{self.size}'


def parse_index(data: bytes) -> (int, List[Entry]):
    """Parse an index file, returning its schema version and its entries."""
    lines = data.decode('utf-8').splitlines()
    if not lines:
        raise IndexFormatError('Empty index')
    try:
        schema = int(lines[0])
    except ValueError:
        raise IndexFormatError(f'Unknown index header {lines[0]!r}')
    if schema not in (3, 4):
        raise IndexFormatError(f'Unsupported index schema {schema}')

    body = lines[1:]
    if schema == 4 and body and body[0].startswith('0:'):
        body = body[1:]  # Summary line; recomputed when writing

    entries = []
    for line in body:
        if not line.strip():
            continue
        parts = line.split(':')
        if len(parts) != 5:
            raise IndexFormatError(f'Malformed index line {line!r}')
        hash_, type_, id_, subfiles, size = parts
        entries.append(Entry(hash_, type_, id_, int(subfiles), int(size)))
    return schema, entries


def format_index(entries: List[Entry], schema: int, index_id: str = '.') -> bytes:
    entries = sorted(entries, key=lambda e: e.id)
    lines = [str(schema)]
    if schema >= 4:
        total = sum(e.size for e in entries)
        lines.append(f'0:{index_id}:{len(entries)}:{total}')
    lines.extend(e.line() for e in entries)
    return ('\n'.join(lines) + '\n').encode('utf-8')


def blob_hash(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def index_hash(entries: List[Entry]) -> str:
    """The hash under which an index is stored.

    This is computed from the hashes of the entries, sorted by ID, rather
    than from the text of the index file.
    """
    hasher = hashlib.sha256()
    for entry in sorted(entries, key=lambda e: e.id):
        hasher.update(bytes.fromhex(entry.hash))
    return hasher.hexdigest()


def file_entry(name: str, data: bytes) -> Entry:
    return Entry(blob_hash(data), FILE_ENTRY_TYPE, name, 0, len(data))


def doc_entry(doc_id: str, hash_: str, files: List[Entry], schema: int) -> Entry:
    # Schema 3 clients write 0 for the size of a document entry
    size = sum(f.size for f in files) if schema >= 4 else 0
    return Entry(hash_, DOC_ENTRY_TYPE, doc_id, len(files), size)

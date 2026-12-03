# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Backing up the reMarkable Cloud to a local folder.

Every document is saved as a .zip of its files (the same as rM Drive's
"reMarkable files" mode), handwriting and all, in the same folders as in
the cloud.  To restore one, copy the .zip into the rM Drive folder, which
uploads it as a new document; reMarkable's own apps import such files too.

Backups are incremental: a list of what was saved (.rmdrive-backup.json)
records each document's hash, so only changed documents are downloaded.
Documents deleted in the cloud, or in its trash, are kept in the backup.
"""

import json
import logging
import os
from pathlib import Path

import trio

from .cloud.const import ROOT_ID
from .cloud.items import Document, Folder, get_tree

log = logging.getLogger(__name__)

MANIFEST = '.rmdrive-backup.json'
DOWNLOADS_AT_ONCE = 4


def default_folder():
    from .config import get_config
    folder = get_config('backup')['folder'] or '~/reMarkable-backup'
    return Path(os.path.expanduser(folder))


def last_backup(dest=None):
    """time.time() of the last backup to `dest`, or None."""
    dest = Path(dest) if dest else default_folder()
    for name in (MANIFEST, OLD_MANIFEST):
        try:
            return (dest / name).stat().st_mtime
        except OSError:
            pass
    return None


def safe_name(name):
    name = (name or 'Untitled').replace('/', '∕').replace('\0', '')
    if name in ('.', '..'):
        name = name.replace('.', '．')
    return name[:200]


def plan(root):
    """Return [(document, relative path)] for everything outside the trash,
    with duplicate names numbered like in the rM Drive folder."""
    found = []

    def walk(folder, prefix):
        used = set()

        def unique(name, ext=''):
            candidate, n = name + ext, 2
            while candidate.lower() in used:
                candidate, n = f'{name} ({n}){ext}', n + 1
            used.add(candidate.lower())
            return candidate

        children = sorted(folder.children, key=lambda c: (c.name.lower(), c.id))
        for child in children:
            if isinstance(child, Folder) and not child.virtual:
                walk(child, prefix / unique(safe_name(child.name)))
            elif isinstance(child, Document):
                found.append((child, prefix / unique(safe_name(child.name), '.zip')))

    walk(root, Path())
    return found


OLD_MANIFEST = '.rmfuse-backup.json'   # From before the rename


def read_manifest(dest):
    old = dest / OLD_MANIFEST
    if old.exists() and not (dest / MANIFEST).exists():
        try:
            old.replace(dest / MANIFEST)
        except OSError:
            pass
    try:
        data = json.loads((dest / MANIFEST).read_text())
        return data if isinstance(data, dict) else {}
    except (OSError, ValueError):
        return {}


def write_manifest(dest, manifest):
    tmp = dest / (MANIFEST + '.tmp')
    tmp.write_text(json.dumps(manifest, indent=1, ensure_ascii=False))
    tmp.replace(dest / MANIFEST)


class Result:
    def __init__(self):
        self.saved = 0       # downloaded (new or changed)
        self.moved = 0       # renamed or moved in the cloud
        self.unchanged = 0
        self.failed = []     # (path, error)
        self.root_hash = None  # the cloud's state that was backed up

    @property
    def summary(self):
        parts = [f'{self.saved} saved', f'{self.unchanged} unchanged']
        if self.moved:
            parts.insert(1, f'{self.moved} moved')
        if self.failed:
            parts.append(f'{len(self.failed)} failed')
        return ', '.join(parts)


async def backup(dest=None, progress=None):
    """Back up every document to `dest`.  `progress(done, total)` is called
    as it goes.  Returns a Result."""
    dest = Path(dest) if dest else default_folder()
    dest.mkdir(parents=True, exist_ok=True)
    tree = await get_tree()
    await tree.get_by_id(ROOT_ID)  # Fresh file list
    todo = plan(tree.root)
    manifest = read_manifest(dest)
    result = Result()
    result.root_hash = tree.root_hash
    total = len(todo)
    done = 0
    limit = trio.Semaphore(DOWNLOADS_AT_ONCE)

    def report():
        if progress:
            progress(done, total)

    async def save(doc, rel):
        nonlocal done
        path = dest / rel
        old = manifest.get(doc.id) or {}
        old_path = dest / old['path'] if old.get('path') else None
        try:
            if old.get('hash') == doc.hash and old_path and old_path.exists():
                if old_path != path:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    old_path.replace(path)
                    result.moved += 1
                else:
                    result.unchanged += 1
            else:
                async with limit:
                    data = (await doc.raw()).getvalue()
                path.parent.mkdir(parents=True, exist_ok=True)
                tmp = path.with_name(path.name + '.part')
                await trio.to_thread.run_sync(tmp.write_bytes, data)
                tmp.replace(path)
                stamp = doc.mtime.timestamp()
                os.utime(path, (stamp, stamp))
                if old_path and old_path != path and old_path.exists():
                    old_path.unlink()
                result.saved += 1
            manifest[doc.id] = {'hash': doc.hash, 'path': str(rel), 'name': doc.name}
        except Exception as error:
            log.warning(f'Could not back up {rel}: {error}')
            result.failed.append((str(rel), str(error)))
        done += 1
        report()

    report()
    try:
        async with trio.open_nursery() as nursery:
            for doc, rel in todo:
                nursery.start_soon(save, doc, rel)
    finally:
        write_manifest(dest, manifest)
    return result


def run_cli(folder=None):
    """`rmdrive --backup [folder]`."""
    import sys
    dest = Path(os.path.expanduser(folder)) if folder else default_folder()
    print(f'Backing up the reMarkable Cloud to {dest}')

    def progress(done, total):
        print(f'\r  {done} of {total} documents', end='', flush=True)

    try:
        result = trio.run(backup, dest, progress)
    except KeyboardInterrupt:
        print('\nStopped; run it again to continue.')
        return 1
    except Exception as error:
        print(f'\nBackup failed: {error}', file=sys.stderr)
        return 1
    print(f'\nDone: {result.summary}.')
    for path, error in result.failed:
        print(f'  Could not save {path}: {error}', file=sys.stderr)
    return 1 if result.failed else 0

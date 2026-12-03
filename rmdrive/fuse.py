# Copyright 2020-2021 Robert Schroll
# This file is part of rM Drive and is distributed under the MIT license.

import argparse
import collections
from collections import defaultdict
import errno
from importlib import metadata
import io
import json
import logging
import os
import platform
import re
import socket
import stat
import uuid
import subprocess
import sys
import time
from urllib.parse import urlparse

import bidict
import trio

from .cloud import Document, Folder, Item, invalidate_cache, get_client_s
from .cloud.items import VirtualFolder
from .cloud.const import AUTH_HOST, ROOT_ID, SYNC_HOST, FileType
from .cloud.exceptions import ApiError, AuthError, RenderError, VirtualItemError
from .cloud.utils import now

from . import rendercache, updates
from .config import FSMode, get_config, write_default_config
from .fuselib import async_op, fuse, is_pyfuse3
from .status import current_task, status

log = logging.getLogger(__name__)
try:
    VERSION = metadata.version('rmdrive')
except metadata.PackageNotFoundError:
    VERSION = 'unknown'

# Desktop trash folders (freedesktop trash spec).  File managers "move to
# trash" by making $mount/.Trash-<uid>/{files,info}, writing a .trashinfo
# file into info/ and renaming the item into files/.  These folders can't be
# stored in the cloud, so we keep them in memory, hidden from listings, and
# turn a move into files/ into a move to the reMarkable trash.
# Opening a file that takes longer than this shows a notification
SLOW_OPEN_SECONDS = 3
# How long the kernel may trust file details before asking again
ATTR_TIMEOUT = 15
# Closed files are kept this long, and at most this many, for a quick reopen
RECENT_SECONDS = 60
RECENT_MAX = 4

TRASH_DIR_RE = re.compile(rb'\.Trash(-\d+)?')
DESKTOP_TRASH_PREFIX = 'DESKTOP_TRASH:'


def is_desktop_trash(folder, name):
    return folder.id == ROOT_ID and TRASH_DIR_RE.fullmatch(name) is not None


def in_desktop_trash(item):
    return item.id.startswith(DESKTOP_TRASH_PREFIX)


class MemFile():
    """A small file kept only in memory (desktop trash bookkeeping)."""

    virtual = True

    def __init__(self, name, parent):
        self.name = name
        self.parent = parent
        self.id = f'{DESKTOP_TRASH_PREFIX}file:{uuid.uuid4()}'
        self.data = bytearray()
        self.mtime = now()

    def __repr__(self):
        return f'<MemFile "{self.name}">'

    def describe(self):
        return {'id': self.id, 'name': self.name}

    async def contents(self):
        return io.BytesIO(bytes(self.data))

    async def size(self):
        return len(self.data)

    async def write(self, offset, buf):
        if offset > len(self.data):
            self.data.extend(b'\0' * (offset - len(self.data)))
        self.data[offset:offset + len(buf)] = buf
        self.mtime = now()
        return len(buf)


class ModeFile():

    def __init__(self, fs):
        self._fs = fs
        self._metadata = FSMode.meta  # For reading from file in metadata mode

    def __repr__(self):
        return f'<{self.__class__.__name__} "{self.name}">'

    @property
    def name(self):
        return '.mode'

    @property
    def id(self):
        return 'MODE_ID'

    @property
    def parent(self):
        return ''

    @property
    def virtual(self):
        return True

    @property
    def mtime(self):
        return now()

    def _raw_bytes(self):
        return f'{self._fs.mode}\n'.encode('utf-8')

    async def raw(self):
        return io.BytesIO(self._raw_bytes())

    async def raw_size(self):
        return len(self._raw_bytes())

    async def contents(self):
        return await self.raw()

    async def size(self):
        return await self.raw_size()

    async def type(self):
        return 'mode'

    async def update_metadata(self):
        raise VirtualItemError('Cannot update .mode file')

    async def delete(self):
        raise VirtualItemError('Cannot delete .mode file')

    async def write(self, offset, buf):
        command = buf.decode('utf-8').strip().lower()
        if command == 'refresh':
            await invalidate_cache()
            return len(buf)

        try:
            self._fs.mode = FSMode[command]
        except KeyError:
            raise fuse.FUSEError(errno.EINVAL)  # Invalid argument
        return len(buf)

    async def upload(self, new_contents, type_):
        raise VirtualItemError('Cannot upload .mode file')

    async def annotated(self, **kw):
        return await self.raw()

    async def annotated_size(self):
        return await self.raw_size()


class RmApiFS(fuse.Operations):

    def __init__(self, mode):
        super().__init__()
        self._next_inode = fuse.ROOT_INODE
        self.inode_map = bidict.bidict()
        self.inode_map[self.next_inode()] = ''
        self._mode = None
        self.mode = mode
        self.mode_file = ModeFile(self)
        self.inode_map[self.next_inode()] = self.mode_file.id
        self.write_buffers = dict()
        self.uploading = dict()  # inode -> Document being uploaded
        self.virtual_items = dict()  # id -> desktop trash folders and files
        self.read_buffers = dict()
        # Recently closed files, kept briefly: programs often open a file
        # twice in a row (to check it, then to show it).
        self.recent = collections.OrderedDict()  # key -> (contents, closed at)
        self.loading = dict()  # key -> (trio.Event, result), loads under way
        self._read_keys = dict()  # inode -> key of the contents in read_buffers
        self.fh_count = defaultdict(int)
        self._prev_read_fail_count = 0

    @property
    def mode(self):
        return self._mode

    @mode.setter
    def mode(self, value):
        self._mode = value
        status.set_mode(value)

    async def refresh(self):
        with status.busy('Syncing with the cloud'):
            await invalidate_cache()
            try:
                await self.get_by_id(ROOT_ID)
                status.synced()
            except fuse.FUSEError:
                pass

    def next_inode(self):
        value = self._next_inode
        self._next_inode += 1
        return value

    def get_id(self, inode):
        return self.inode_map[inode]

    def get_inode(self, id_):
        if id_ not in self.inode_map.inverse:
            self.inode_map[self.next_inode()] = id_
        return self.inode_map.inverse[id_]

    async def get_by_id(self, id_):
        if id_ == self.mode_file.id:
            return self.mode_file
        if id_ in self.virtual_items:
            return self.virtual_items[id_]
        try:
            item = await Item.get_by_id(id_)
            status.connected()
            return item
        except ApiError as error:
            log.error(f'Could not get file list from cloud: {error}')
            status.error(f'Cannot reach the reMarkable Cloud: {error}')
            raise fuse.FUSEError(errno.EREMOTEIO)
        except KeyError:
            # It may be a newly-created file that hasn't been uploaded yet
            for item, _ in self.write_buffers.values():
                if item.id == id_:
                    return item
            for item in self.uploading.values():
                if item.id == id_:
                    return item
            log.error(f'Attempt to get non-existent Item {id_}')
            raise fuse.FUSEError(errno.ENOENT)

    async def filename(self, item, pitem=None):
        """The name of `item` as an entry of folder `pitem`."""
        if item == pitem:
            return b'.'
        if pitem and pitem.parent == item.id:
            return b'..'
        if isinstance(item, ModeFile) or in_desktop_trash(item):
            return item.name.encode('utf-8')
        parent = pitem
        if parent is None or item not in getattr(parent, 'children', ()):
            parent = await self.get_by_id(item.parent if item.parent is not None else ROOT_ID)
        for name, child in await self._child_names(parent):
            if child is item:
                return name
        return await self._base_filename(item)

    async def _base_filename(self, item):
        # A '/' can't be part of a file name; show a look-alike instead.
        base = item.name.replace('/', '\u2215').replace('\0', '') or 'Untitled'
        if isinstance(item, (Folder, ModeFile)):
            return base.encode('utf-8')

        if self.mode == FSMode.raw:
            ext = 'zip'
        elif self.mode == FSMode.annot or (self.mode == FSMode.orig and
                                           await item.type() == FileType.notes):
            ext = 'pdf'
        elif self.mode == FSMode.orig:
            ext = str(await item.type())
        else:
            return base.encode('utf-8')
        # Don't double up an extension that is already part of the name
        if not base.lower().endswith('.' + ext):
            base = f'{base}.{ext}'
        return base.encode('utf-8')

    async def _child_names(self, folder):
        """Return [(name, child)] for the children of `folder`, with names
        made unique by numbering duplicates."""
        result = []
        seen = set()
        for child in folder.children:
            name = await self._base_filename(child)
            if is_desktop_trash(folder, name):
                continue
            if name in seen:
                stem, dot, ext = name.rpartition(b'.')
                if not dot or isinstance(child, Folder):
                    stem, ext = name, b''
                n = 2
                while True:
                    candidate = stem + f' ({n})'.encode() + (b'.' + ext if ext else b'')
                    if candidate not in seen:
                        name = candidate
                        break
                    n += 1
            seen.add(name)
            result.append((name, child))
        return result

    async def get_by_name(self, p_inode, name):
        folder = await self.get_by_id(self.get_id(p_inode))
        if folder.id == ROOT_ID and name == self.mode_file.name.encode('utf-8'):
            return self.mode_file
        if is_desktop_trash(folder, name):
            return self.virtual_items.get(DESKTOP_TRASH_PREFIX + name.decode())
        if in_desktop_trash(folder):
            return next((c for c in folder.children if c.name.encode() == name), None)
        for child_name, child in await self._child_names(folder):
            if child_name == name:
                return child
        return None

    @async_op
    async def lookup(self, p_inode, name, ctx=None):
        if name == b'.':
            inode = p_inode
        elif name == b'..':
            folder = await self.get_by_id(self.get_id(p_inode))
            if folder.parent is None:
                raise fuse.FUSEError(errno.ENOENT)
            inode = self.get_inode(folder.parent)
        else:
            item = await self.get_by_name(p_inode, name)
            if item:
                inode = self.get_inode(item.id)
            else:
                raise fuse.FUSEError(errno.ENOENT)

        return await self._getattr(inode, ctx)

    async def _getattr(self, inode, ctx=None):
        entry = fuse.EntryAttributes()

        if inode in self.write_buffers:
            entry.st_mode = (stat.S_IFREG | 0o644)
            entry.st_size = 0
            stamp = int(now().timestamp() * 1e9)
        else:
            item = await self.get_by_id(self.get_id(inode))
            if isinstance(item, Document):
                entry.st_mode = (stat.S_IFREG | 0o444)  # TODO: Permissions?
                if self.mode == FSMode.raw:
                    entry.st_size = await item.raw_size()
                elif self.mode == FSMode.annot or (self.mode == FSMode.orig and
                                                   await item.type() == FileType.notes):
                    entry.st_size = await item.annotated_size()
                elif self.mode == FSMode.orig:
                    entry.st_size = await item.size()
                else:
                    entry.st_size = len(json.dumps(item.describe(), indent=2)) + 1
            elif isinstance(item, Folder):
                entry.st_mode = (stat.S_IFDIR | 0o755)
                entry.st_size = 0
            elif isinstance(item, (ModeFile, MemFile)):
                entry.st_mode = (stat.S_IFREG | 0o644)
                entry.st_size = await item.size()
            stamp = max(int(item.mtime.timestamp() * 1e9), 0)

        entry.st_atime_ns = stamp
        entry.st_ctime_ns = stamp
        entry.st_mtime_ns = stamp
        entry.attr_timeout = ATTR_TIMEOUT
        entry.entry_timeout = ATTR_TIMEOUT
        entry.st_gid = os.getgid()
        entry.st_uid = os.getuid()
        entry.st_ino = inode

        return entry

    @async_op
    async def getattr(self, inode, ctx=None):
        return await self._getattr(inode, ctx)

    @async_op
    async def setattr(self, inode, attr, fields, fh, ctx=None):
        # llfuse calls this to truncate a file before writing to it.  We'll
        # just accept the call, but not do anything.
        log.debug(f'setattr called on {await self.get_by_id(self.get_id(inode))!r}')
        if fields.update_atime:
            log.debug(f'  Attempting to set atime to {attr.st_atime_ns}')
        if fields.update_mtime:
            log.debug(f'  Attempting to set mtime to {attr.st_mtime_ns}')
        if fields.update_mode:
            log.debug(f'  Attempting to set mode to {attr.st_mode}')
        if fields.update_uid:
            log.debug(f'  Attempting to set uid to {attr.st_uid}')
        if fields.update_gid:
            log.debug(f'  Attempting to set gid to {attr.st_gid}')
        if fields.update_size:
            log.debug(f'  Attempting to set size to {attr.st_size}')
        log.debug('  No changes made')
        return await self._getattr(inode, ctx)

    @async_op
    async def readlink(self, inode, ctx=None):
        return NotImplemented

    @async_op
    async def opendir(self, inode, ctx=None):
        return inode

    async def _readdir_entries(self, inode):
        item = await self.get_by_id(self.get_id(inode))
        direntries = [item]
        if item.parent is not None:
            direntries.append(await self.get_by_id(item.parent))
        if item.name == '':
            direntries.append(self.mode_file)
        direntries.extend(item.children)
        return item, direntries

    async def _readdir_named(self, inode):
        item, direntries = await self._readdir_entries(inode)
        children = {id(child): name for name, child in await self._child_names(item)}
        all_children = {id(child) for child in item.children}
        named = []
        for c in direntries:
            name = children.get(id(c)) if c is not item else None
            if name is None:
                if c is not item and id(c) in all_children:
                    continue  # Hidden, like desktop trash folders
                name = await self.filename(c, item)
            named.append((name, c))
        return named

    if is_pyfuse3:
        @async_op
        async def readdir(self, inode, start_id, token):
            named = await self._readdir_named(inode)
            for i, (name, c) in enumerate(named[start_id:]):
                if not fuse.readdir_reply(token, name,
                                          await self._getattr(self.get_inode(c.id)),
                                          start_id + i + 1):
                    break

    else:
        def readdir(self, inode, start_id):
            named = trio.run(self._readdir_named, inode)
            for i, (name, c) in enumerate(named[start_id:]):
                attrs = trio.run(self._getattr, self.get_inode(c.id))
                yield name, attrs, start_id + i + 1

    def _get_file_handle(self, inode):
        self.fh_count[inode] += 1
        return fuse.FileInfo(fh=inode, direct_io=True)  # direct_io means our size doesn't have to be correct

    @async_op
    async def open(self, inode, flags, ctx=None):
        log.debug(f'Opening inode {inode} with flags {flags}')
        if inode not in self.inode_map:
            raise fuse.FUSEError(errno.ENOENT)
        if (flags & os.O_RDWR or flags & os.O_WRONLY) and self.get_id(inode) != self.mode_file.id \
                and not self.get_id(inode).startswith(DESKTOP_TRASH_PREFIX):
            raise fuse.FUSEError(errno.EPERM)

        # Get the contents once and cache in anticipation of multiple read calls.
        if inode not in self.read_buffers:
            item = await self.get_by_id(self.get_id(inode))
            busy = status.busy(f'Opening {item.name}')
            busy.__enter__()
            try:
                contents = await self._load_shared(item)
            except RenderError as error:
                log.error(str(error))
                status.notify(f'Could not show {item.name}', str(error), key=f'render {item.id}')
                raise fuse.FUSEError(errno.EIO)
            except ApiError as error:
                log.error(f'Could not download {item}: {error}')
                status.notify(f'Could not download {item.name}', str(error),
                              key=f'download {item.id}')
                raise fuse.FUSEError(errno.EREMOTEIO)
            finally:
                busy.__exit__(None, None, None)
            self.read_buffers[inode] = contents
            self._read_keys[inode] = self._cache_key(item)

        return self._get_file_handle(inode)

    async def _load(self, item):
        if isinstance(item, (ModeFile, MemFile)):
            return await item.contents()
        if self.mode == FSMode.meta:
            return io.BytesIO((json.dumps(item.describe(), indent=2) + '\n').encode('utf-8'))
        if self.mode == FSMode.raw:
            return await item.raw()
        if self.mode == FSMode.annot or (self.mode == FSMode.orig and
                                         await item.type() == FileType.notes):
            kw = get_config('render')
        task = current_task.get()
        if task is not None:
            name = item.name
            kw['progress_cb'] = lambda pct: task.set_from_thread(
                f'Opening {name} · {pct:.0f}%')
        return await item.annotated(**kw)
        return await item.contents()

    def _cache_key(self, item):
        if isinstance(item, (ModeFile, MemFile)):
            return None  # Contents change; never reuse
        return (item.id, getattr(item, 'hash', None), str(self.mode))

    async def _load_shared(self, item):
        """Load contents, reusing a file that was just closed, or one that is
        already being loaded for another open."""
        key = self._cache_key(item)
        if key is None:
            return await self._load_with_notice(item)

        now_ = time.monotonic()
        for old_key, (_, closed) in list(self.recent.items()):
            if now_ - closed > RECENT_SECONDS:
                del self.recent[old_key]
        if key in self.recent:
            contents, _ = self.recent.pop(key)
            log.debug(f'Reusing recently closed {item}')
            return self._copy(contents)

        if key in self.loading:
            done, result = self.loading[key]
            await done.wait()
            if 'error' in result:
                raise result['error']
            return self._copy(result['contents'])

        disk_key = self._disk_key(item)
        cached = rendercache.get(disk_key)
        if cached is not None:
            log.debug(f'Using saved copy of {item}')
            return io.BytesIO(cached)

        done, result = trio.Event(), {}
        self.loading[key] = (done, result)
        try:
            contents = await self._load_with_notice(item)
            if disk_key is not None:
                contents.seek(0)
                data = contents.read()
                limit = get_config('cache')['documents_mb'] * 1024 * 1024
                await trio.to_thread.run_sync(rendercache.put, disk_key, data, limit)
                contents = io.BytesIO(data)
            result['contents'] = contents
        except Exception as error:
            result['error'] = error
            raise
        finally:
            del self.loading[key]
            done.set()
        return result['contents']

    def _disk_key(self, item):
        """Key for keeping this item's contents on disk, or None."""
        if self.mode == FSMode.meta or isinstance(item, (ModeFile, MemFile)):
            return None
        settings = None
        if self.mode in (FSMode.annot, FSMode.orig):
            # Rendered pages depend on the settings and on the page templates
            from . import templates
            from .cloud import items as cloud_items
            tree = cloud_items._tree
            from .render import renderer_fingerprint
            settings = dict(get_config('render'),
                            renderer=renderer_fingerprint(),
                            templates=templates.local_fingerprint(),
                            cloud_templates=tree.templates_fingerprint() if tree else [])
        return rendercache.make_key(getattr(item, 'hash', None), self.mode, settings)

    async def background_refresh(self):
        """Check the cloud for changes regularly, so they show up without
        waiting for someone to look.  The interval is read from the settings
        each time, so changes apply at once."""
        from .preferences import refresh_seconds
        while True:
            seconds = refresh_seconds()
            await trio.sleep(seconds or 60)
            if seconds is None:
                continue
            try:
                await invalidate_cache()
                await self.get_by_id(ROOT_ID)
                status.synced()
            except fuse.FUSEError:
                pass  # Already reported through the status

    @staticmethod
    def _copy(contents):
        contents.seek(0)
        return io.BytesIO(contents.read())

    def _remember(self, fh, contents):
        key = self._read_keys.pop(fh, None)
        if key is None:
            return
        self.recent[key] = (contents, time.monotonic())
        while len(self.recent) > RECENT_MAX:
            self.recent.popitem(last=False)

    async def _load_with_notice(self, item):
        """Load a file's contents.  If that takes a while, say so in a
        notification, and say again when it is ready."""
        if isinstance(item, (ModeFile, MemFile)):
            return await self._load(item)
        result = {}
        started = time.monotonic()

        async def load():
            try:
                result['contents'] = await self._load(item)
            except Exception as error:
                result['error'] = error
            finally:
                nursery.cancel_scope.cancel()

        async def notice():
            await trio.sleep(SLOW_OPEN_SECONDS)
            result['slow'] = True
            status.notify(f'Opening "{item.name}"…',
                          'This can take a moment.')

        async with trio.open_nursery() as nursery:
            nursery.start_soon(load)
            nursery.start_soon(notice)
        if 'error' in result:
            raise result['error']
        if result.get('slow'):
            status.notify(f'"{item.name}" is ready',
                          f'Took {time.monotonic() - started:.0f} s.',
                          sound='complete')
        return result['contents']

    @async_op
    async def read(self, fh, start, size):
        log.debug(f'Reading from {fh} at {start}, length {size}')
        if fh not in self.read_buffers:
            log.error(f'Trying to read from {fh}, but no buffer available')
            raise fuse.FUSEError(errno.ENODATA)

        contents = self.read_buffers[fh]
        contents.seek(start)
        retval = contents.read(size)
        # Due to inaccurate size estimates, some applications continually
        # try to read past the end of the file, despite consistently getting
        # no data.  Throwing an error alerts them to the problem.
        if not retval:
            log.debug(f'  No data available; {self._prev_read_fail_count} previous failures')
            self._prev_read_fail_count += 1
            if self._prev_read_fail_count > 1:
                raise fuse.FUSEError(errno.ENODATA)
        else:
            self._prev_read_fail_count = 0
        return retval

    @async_op
    async def create(self, p_inode, name, mode, flags, ctx=None):
        existing = await self.get_by_name(p_inode, name)
        if existing:
            raise fuse.FUSEError(errno.EEXIST)
        parent = self.get_id(p_inode)
        if parent.startswith(DESKTOP_TRASH_PREFIX):
            folder = self.virtual_items[parent]
            memfile = MemFile(name.decode('utf-8', 'replace'), parent)
            folder.children.append(memfile)
            self.virtual_items[memfile.id] = memfile
            inode = self.get_inode(memfile.id)
            return (self._get_file_handle(inode), await self._getattr(inode, ctx))
        basename, _, ext = name.decode('utf-8').replace('\u2215', '/').rpartition('.')
        if not basename:
            basename, ext = ext, ''
        if ext and ext.lower() not in ('pdf', 'epub', 'zip', 'rmdoc'):
            # Refuse straight away, so the copy fails visibly
            log.warning(f'Refusing to create {name}: only PDF and EPUB files can be uploaded')
            if not name.startswith(b'.'):
                status.notify(f'Cannot upload {name.decode("utf-8", "replace")}',
                              'Only PDF, EPUB and reMarkable document (.rmdoc or raw '
                              '.zip) files can be uploaded.', key=f'refuse {name}')
            raise fuse.FUSEError(errno.EPERM)
        if not ext:
            log.warning(f'Trying to create file {name}.  '
                        'If this is not a PDF or EPUB file, it will fail.')
        document = Document.new(basename, parent)
        inode = self.get_inode(document.id)
        self.write_buffers[inode] = (document, b'')
        log.debug(f'Created {basename} for {name}, with inode {inode} and ID {document.id}')
        return (self._get_file_handle(inode), await self._getattr(inode, ctx))

    @async_op
    async def write(self, fh, offset, buf):
        log.debug(f'Writing to {fh} at {offset}, length {len(buf)}')
        if self.get_id(fh) == self.mode_file.id:
            return await self.mode_file.write(offset, buf)
        if self.get_id(fh) in self.virtual_items:
            return await self.virtual_items[self.get_id(fh)].write(offset, buf)

        if fh in self.write_buffers:
            document, data = self.write_buffers[fh]
            self.write_buffers[fh] = (document, data[:offset] + buf + data[offset + len(buf):])
            return len(buf)

        raise fuse.FUSEError(errno.EPERM)

    @async_op
    async def release(self, fh):
        if self.fh_count[fh] > 0:
            self.fh_count[fh] -= 1

        if self.fh_count[fh] > 0:
            log.debug(f'Decremented count on inode {fh}')
            return

        log.debug(f'Releasing inode {fh}')
        if fh in self.read_buffers:
            self._remember(fh, self.read_buffers.pop(fh))

        if fh not in self.write_buffers:
            return

        document, data = self.write_buffers.pop(fh)
        if data.startswith(b'%PDF'):
            type_ = FileType.pdf
        elif b'mimetypeapplication/epub+zip' in data[:100]:
            type_ = FileType.epub
        elif data.startswith(b'PK'):
            return await self._import_raw(fh, document, data)
        else:
            log.error(f'Error: Not a PDF or EPUB file (file was {document.name})')
            status.notify(f'Upload failed: {document.name}',
                          'Only PDF and EPUB files can be uploaded to the reMarkable.',
                          urgent=True)
            raise fuse.FUSEError(errno.EIO)  # Unfortunately, this will be ignored
        self.uploading[fh] = document
        try:
            with status.busy(f'Uploading {document.name}'):
                await document.upload(io.BytesIO(data), type_)
        except ApiError as error:
            log.error(f'API Error: {error}')
            status.notify(f'Upload failed: {document.name}', str(error), urgent=True)
            raise fuse.FUSEError(errno.EREMOTEIO)  # Unfortunately, this will be ignored
        finally:
            self.uploading.pop(fh, None)
        status.notify(f'Uploaded {document.name}',
                      'Appears on your reMarkable after the next sync.', sound='complete')

    async def _import_raw(self, fh, document, data):
        self.uploading[fh] = document
        try:
            with status.busy(f'Uploading {document.name}'):
                await document.import_raw(data)
        except ValueError as error:
            log.error(f'Cannot import {document.name}: {error}')
            status.notify(f'Upload failed: {document.name}',
                          f'This zip is not a reMarkable document ({error}).', urgent=True)
            raise fuse.FUSEError(errno.EIO)
        except ApiError as error:
            log.error(f'API Error: {error}')
            status.notify(f'Upload failed: {document.name}', str(error), urgent=True)
            raise fuse.FUSEError(errno.EREMOTEIO)
        finally:
            self.uploading.pop(fh, None)
        status.notify(f'Uploaded {document.name}',
                      'With handwriting.  Appears after the next sync.', sound='complete')

    @async_op
    async def rename(self, p_inode_old, name_old, p_inode_new, name_new, flags, ctx=None):
        log.debug(f'Renaming {name_old} (in {p_inode_old}) to {name_new} (in {p_inode_new})')
        item = await self.get_by_name(p_inode_old, name_old)
        if item is None:
            raise fuse.FUSEError(errno.ENOENT)
        parent_new = await self.get_by_id(self.get_id(p_inode_new))

        if in_desktop_trash(item) or in_desktop_trash(parent_new):
            return await self._rename_desktop_trash(item, parent_new, name_new)

        basename = name_new.decode('utf-8').replace('\u2215', '/')
        if not isinstance(item, Folder) and '.' in basename:
            basename = basename.rsplit('.', 1)[0]
        if p_inode_old != p_inode_new and await self.get_by_name(p_inode_new, name_new):
            raise fuse.FUSEError(errno.EEXIST)

        try:
            item.parent = parent_new.id
            item.name = basename
            await item.update_metadata()
        except ApiError:
            raise fuse.FUSEError(errno.EREMOTEIO)
        except (VirtualItemError, AttributeError):  # AttributeError from .mode file
            raise fuse.FUSEError(errno.EPERM)

    async def _rename_desktop_trash(self, item, parent_new, name_new):
        name = name_new.decode('utf-8', 'replace')
        if isinstance(item, MemFile) and in_desktop_trash(parent_new):
            # Bookkeeping files moving around inside the desktop trash
            old_parent = self.virtual_items[item.parent]
            old_parent.children.remove(item)
            for other in [c for c in parent_new.children if c.name == name]:
                parent_new.children.remove(other)
                self.virtual_items.pop(other.id, None)
            item.name, item.parent = name, parent_new.id
            parent_new.children.append(item)
            return
        if parent_new.id.endswith('/files') and not in_desktop_trash(item) \
                and not getattr(item, 'virtual', True):
            # "Move to trash": put it in the reMarkable trash instead
            log.info(f'Moving {item} to the reMarkable trash')
            try:
                with status.busy(f'Moving {item.name} to the trash'):
                    await item.delete()
            except ApiError as error:
                status.notify(f'Could not delete {item.name}', str(error), urgent=True)
                raise fuse.FUSEError(errno.EREMOTEIO)
            return
        raise fuse.FUSEError(errno.EPERM)

    @async_op
    async def unlink(self, p_inode, name, ctx=None):
        log.debug(f'Unlinking {name}')
        item = await self.get_by_name(p_inode, name)
        if item is None:
            raise fuse.FUSEError(errno.ENOENT)
        if isinstance(item, MemFile):
            self.virtual_items[item.parent].children.remove(item)
            self.virtual_items.pop(item.id, None)
            return
        if isinstance(item, Folder):
            raise fuse.FUSEError(errno.EISDIR)
        try:
            await item.delete()
        except ApiError:
            raise fuse.FUSEError(errno.EREMOTEIO)
        except VirtualItemError:
            raise fuse.FUSEError(errno.EPERM)

    @async_op
    async def rmdir(self, p_inode, name, ctx=None):
        log.debug(f'Removing directory {name}')
        item = await self.get_by_name(p_inode, name)
        if item is None:
            raise fuse.FUSEError(errno.ENOENT)
        if not isinstance(item, Folder):
            raise fuse.FUSEError(errno.ENOTDIR)
        if item.children:
            raise fuse.FUSEError(errno.ENOTEMPTY)
        try:
            await item.delete()
        except ApiError:
            raise fuse.FUSEError(errno.EREMOTEIO)
        except VirtualItemError:
            raise fuse.FUSEError(errno.EPERM)

    @async_op
    async def mkdir(self, p_inode, name, mode, ctx=None):
        log.debug(f'Making directory {name}')
        folder = await self.get_by_id(self.get_id(p_inode))
        if is_desktop_trash(folder, name) or in_desktop_trash(folder):
            if await self.get_by_name(p_inode, name):
                raise fuse.FUSEError(errno.EEXIST)
            if in_desktop_trash(folder):
                raise fuse.FUSEError(errno.EPERM)
            return await self._getattr(self.get_inode(self._make_desktop_trash(name).id))
        existing = await self.get_by_name(p_inode, name)
        if existing:
            raise fuse.FUSEError(errno.EEXIST)
        parent = self.get_id(p_inode)
        folder = Folder.new(name.decode('utf-8'), parent)
        try:
            await folder.upload()
        except ApiError:
            raise fuse.FUSEError(errno.EREMOTEIO)
        except VirtualItemError:
            raise fuse.FUSEError(errno.EPERM)

        inode = self.get_inode(folder.id)
        return await self._getattr(inode)

    def _make_desktop_trash(self, name):
        name = name.decode()
        trash = VirtualFolder(name, DESKTOP_TRASH_PREFIX + name, ROOT_ID)
        self.virtual_items[trash.id] = trash
        for sub in ('files', 'info'):
            child = VirtualFolder(sub, f'{trash.id}/{sub}', trash.id)
            trash.children.append(child)
            self.virtual_items[child.id] = child
        return trash

    @async_op
    async def statfs(self, ctx=None):
        stats = fuse.StatvfsData()
        # Block size, suggests optimal read sizes.  Presumably, we want this
        # large, but I don't know what the limits are.  This is what my root
        # filesystem has.  SSHFS also uses 4096, but sets to 0 on Apple.
        # See https://github.com/libfuse/sshfs/commit/db149d1d874ccf044f3ed8d8f980452506b8fb4b
        stats.f_bsize = stats.f_frsize = 4096

        # Number of blocks.  Some examples set to 0, others to large numbers.
        stats.f_blocks = stats.f_bfree = stats.f_bavail = 2**32 / stats.f_frsize

        # Number of files.  Some set to 0, others to large numbers.
        stats.f_files = stats.f_ffree = stats.f_favail = 10000

        # Longest allowed name.  File managers refuse every name if this is 0.
        stats.f_namemax = 255

        return stats


class WriteConfigAction(argparse.Action):
    def __call__(self, parser, namespace, values, option_string=None):
        write_default_config()
        parser.exit()

def parse_args():
    defaults = get_config('mount')
    mountpoint = defaults['mountpoint']
    parser = argparse.ArgumentParser()
    parser.add_argument('mountpoint', type=str, help="Mount point of filesystem "
                        f"(default: {DEFAULT_MOUNTPOINT})",
                        default=mountpoint or DEFAULT_MOUNTPOINT, nargs='?')
    parser.add_argument('-v', '--verbose', action='count', default=0,
                        help="Enable verbose output (-vv for even more verbosity)")
    parser.add_argument('-m', '--mode', type=FSMode, choices=list(FSMode),
                        default=defaults['mode'], help="Type of files to mount")
    parser.add_argument('--write-config', action=WriteConfigAction, nargs=0,
                        help="Write a default configurations file")
    parser.add_argument('--allow-other', dest='allow_other', action='store_true',
                        help="Enable the allow_other FUSE flag")
    parser.add_argument('--no-tray', dest='tray', action='store_false',
                        help="Don't show an icon in the system tray")
    parser.add_argument('--no-notifications', dest='notifications', action='store_false',
                        help="Don't show desktop notifications")
    parser.add_argument('--autostart', choices=['on', 'off'],
                        help="Start (or stop starting) rM Drive at login, then exit")
    parser.add_argument('--menu-entry', choices=['on', 'off'],
                        help="Add (or remove) rM Drive in the desktop's app menu, then exit")
    parser.add_argument('--logout', action='store_true',
                        help="Unmount, stop starting at login, and forget the login and "
                        "cached file list on this computer, then exit")
    parser.add_argument('--backup', nargs='?', const='', metavar='FOLDER',
                        help="Save every document as a .zip (handwriting and all) in FOLDER "
                        "(default: ~/reMarkable-backup), then exit; only changed documents "
                        "are downloaded again")
    parser.add_argument('--launch', action='store_true',
                        help="Open the folder, mounting it first if needed (used by the "
                        "app menu entry)")
    parser.add_argument('--version', action='version', version=VERSION)
    options = parser.parse_args()
    options.mountpoint = os.path.expanduser(options.mountpoint)
    return options

def isconnected(timeout=5):
    # timeout is expressed in seconds
    for url in (SYNC_HOST, AUTH_HOST):
        try:
            host = urlparse(url).hostname
            socket.create_connection((host, 443), timeout).close()
            return True
        except OSError:
            pass
    return False

def set_autostart(options):
    from . import service
    try:
        if options.autostart == 'on':
            service.enable(options.mountpoint)
            print(f'rM Drive will mount {options.mountpoint} when you log in.')
            print('To start it now:  systemctl --user start rmdrive')
        else:
            service.disable(stop=True)
            print('rM Drive will no longer start at login.')
    except (OSError, RuntimeError) as error:
        print(f'Could not change autostart: {error}', file=sys.stderr)
        return 1
    return 0


PROJECT_URL = 'https://github.com/KlimaRitter/rmdrive'
# Shown under this name in file managers' sidebars
DEFAULT_MOUNTPOINT = '~/reMarkable'


def open_folder(path, token=None):
    """Open `path` in the file manager.  An activation token (from the
    panel) lets a Wayland compositor bring the new window to the front."""
    env = None
    if token:
        env = dict(os.environ, XDG_ACTIVATION_TOKEN=token, DESKTOP_STARTUP_ID=token)
    try:
        subprocess.Popen(['xdg-open', path], stdout=subprocess.DEVNULL, env=env,
                         stderr=subprocess.DEVNULL, start_new_session=True)
    except OSError as error:
        status.notify('rM Drive', f'Could not open the folder: {error}')


def set_menu_entry(options):
    from . import service
    try:
        if options.menu_entry == 'on':
            print(f'Added to the app menu: {service.install_menu_entry()}')
        else:
            service.remove_menu_entry()
            print('Removed from the app menu.')
    except OSError as error:
        print(f'Could not change the app menu entry: {error}', file=sys.stderr)
        return 1
    return 0


def logout(options):
    from . import service
    from .cloud.logout import REMINDER, logout as forget
    mountpoint = options.mountpoint
    try:
        service.disable(stop=True)
    except (OSError, RuntimeError) as error:
        print(f'Could not stop the rM Drive service: {error}', file=sys.stderr)
    if os.path.ismount(mountpoint):
        result = subprocess.run(['fusermount3', '-u', mountpoint], capture_output=True, text=True)
        if result.returncode != 0:
            print(f'Could not unmount {mountpoint}: {result.stderr.strip()}\n'
                  'Close any programs using it (or quit rM Drive from its tray menu) and '
                  'try again.', file=sys.stderr)
            return 1
    for path in forget():
        print(f'Cleared {path}')
    print('Logged out.  rM Drive will ask for a new one-time code next time.')
    print(REMINDER)
    return 0


def launch(options):
    """Open the folder, mounting it first if needed.  Returns an exit code,
    or None to go on and mount it in this process."""
    from . import service
    mountpoint = options.mountpoint
    if os.path.ismount(mountpoint):
        open_folder(mountpoint)
        return 0
    if service.is_enabled():
        subprocess.run(['systemctl', '--user', 'start', service.UNIT_NAME])
        for _ in range(60):
            if os.path.ismount(mountpoint):
                open_folder(mountpoint)
                return 0
            time.sleep(0.5)
        return 1
    return None


_announced = {}   # 'commit': the update last announced in a notification


async def check_updates_now(manual=False):
    """Ask GitHub for a newer version and show it in the menu.  When the user
    asked (`manual`), always say what came of it.  Returns the update or None."""
    info = updates.install_info()
    if info is None:
        if manual:
            status.notify('rM Drive', 'This copy was not installed with the installer, '
                          'so it can\'t update itself.')
        return None
    with status.busy('Checking for updates'):
        try:
            found = await updates.latest(info)
        except Exception as error:
            log.debug(f'Update check failed: {error}')
            if manual:
                status.notify('Could not check for updates', str(error) or 'No connection')
            return status.update
    status.set_update(found)
    if found and (manual or found[0] != _announced.get('commit')):
        _announced['commit'] = found[0]
        status.notify('An update for rM Drive is available',
                      'Install it from the rM Drive menu in the top bar.')
    elif manual:
        status.notify('rM Drive is up to date', 'You are using the newest version.')
    return found


async def check_for_updates():
    """Look for a newer version on GitHub soon after starting, then once a
    day, and offer it."""
    if updates.install_info() is None:
        return  # Not installed with the installer
    await trio.sleep(updates.FIRST_CHECK_SECONDS)
    while True:
        if not get_config('updates')['check']:
            await trio.sleep(3600)  # Turned off in the settings; look again later
            continue
        await check_updates_now()
        await trio.sleep(updates.CHECK_EVERY_SECONDS)


_restart_requested = [False]   # Start again after unmounting, to use an update


def restart_now():
    """Replace this process with a fresh one, with the same arguments."""
    log.info('Restarting after an update')
    logging.shutdown()
    os.execv(sys.executable, sys.orig_argv)


async def install_update():
    status.notify('Updating rM Drive…', 'This takes a moment.')
    try:
        process = await trio.to_thread.run_sync(updates.start_update)
    except Exception as error:
        status.notify('rM Drive could not be updated', str(error), urgent=True)
        return
    if process is None:
        return  # The service restarts itself with the new version
    output, _ = await trio.to_thread.run_sync(process.communicate)
    if process.returncode == 0:
        status.set_update(None)
        status.notify('rM Drive was updated', 'Restarting with the new version…', sound='complete')
        _restart_requested[0] = True
        await trio.sleep(0.5)  # Let the notification go out
        fuse.terminate()
    else:
        last = (output or b'').decode('utf-8', 'replace').strip().splitlines()[-1:] or ['']
        status.notify('rM Drive could not be updated', last[0], urgent=True)


_backing_up = False


async def back_up_now(quiet=False):
    """Back up everything.  `quiet` (for automatic backups) only reports
    problems."""
    global _backing_up
    from . import backup
    if _backing_up:
        if not quiet:
            status.notify('A backup is already running')
        return
    _backing_up = True
    try:
        def progress(done, total):
            _backup_task['text'] = f'Backing up · {done} of {total} documents'
            task.set(_backup_task['text'])

        with status.busy('Backing up') as task:
            _backup_task['text'] = 'Backing up'
            try:
                result = await backup.backup(progress=progress)
            finally:
                _backup_task.clear()
    except Exception as error:
        status.notify('Backup failed', str(error), urgent=True)
        return
    finally:
        _backing_up = False
    if result.failed:
        status.notify('Backup finished with problems',
                      f'{len(result.failed)} documents could not be saved.', urgent=True)
    elif not quiet:
        status.notify('Backup done', f'{result.summary}, in {backup.default_folder()}',
                      sound='complete')
    return result


_auto_backup = [True]
_backed_up = {}   # 'root': the cloud's root hash at the last automatic backup
_backup_task = {}  # 'text': progress of a backup under way


def backup_folder():
    from . import backup
    return backup.default_folder()


def backup_status():
    """(text of a backup under way or None, time of the last backup or None)"""
    from . import backup
    return _backup_task.get('text'), backup.last_backup()


async def change_backup_folder():
    from .cloud.api import choose_folder
    from .config import set_option
    folder = await trio.to_thread.run_sync(
        choose_folder, 'Where should backups go?', backup_folder())
    if not folder:
        return
    set_option('backup', 'folder', folder)
    _backed_up.clear()  # Fill the new folder at the next check
    status.notify('Backups now go to', folder)


def set_auto_backup(enable, quiet=False):
    from . import backup
    from .config import set_option
    set_option('backup', 'auto', enable)
    _auto_backup[0] = enable
    if quiet:
        return
    if enable:
        status.notify('Automatic backups are on',
                      f'Documents are saved to {backup.default_folder()} when they change.')
    else:
        status.notify('Automatic backups are off')


class BackupControl:
    """Automatic backups, for the settings screens."""

    @property
    def enabled(self):
        return _auto_backup[0]

    def set_enabled(self, on, quiet=False):
        set_auto_backup(on, quiet)

    def folder_changed(self):
        _backed_up.clear()  # Fill the new folder at the next check


async def backup_on_changes():
    """Back up whenever the file list has changed: checked as often as the
    file list is refreshed, so the backup follows the tablet closely.  Only
    changed documents are downloaded."""
    from .cloud.items import get_tree
    from .preferences import refresh_seconds
    retry_at = 0
    await trio.sleep(refresh_seconds() or 3600)
    while True:
        try:
            tree = await get_tree()
            current = tree.root_hash
        except Exception:
            current = None
        if (_auto_backup[0] and current is not None and current != _backed_up.get('root')
                and time.monotonic() >= retry_at):
            result = await back_up_now(quiet=True)
            if result is not None and not result.failed:
                _backed_up['root'] = result.root_hash
            else:
                retry_at = time.monotonic() + 3600  # Don't keep failing every minute
        await trio.sleep(refresh_seconds() or 3600)


def welcome_needed(tray_shown, first):
    """Whether to open the setup page at start.  Without a tray icon the page
    is the only way to the settings, so it opens at every start; with one,
    only the first time."""
    return first or not tray_shown


async def run_pyfuse3(fs, options):
    from . import service
    from .preferences import Preferences, first_run, mark_shown
    from .welcome import WelcomeServer
    desktop = None
    preferences = Preferences(fs, options.mountpoint, BackupControl())
    welcome = WelcomeServer(preferences, open_folder=lambda: open_folder(options.mountpoint))
    running = {}   # 'nursery': where the welcome page is served from

    async def open_welcome(token=None):
        try:
            url = await welcome.start(running['nursery'])
        except OSError as error:
            status.notify('rM Drive', f'Could not show the welcome page: {error}', urgent=True)
            return
        open_folder(url, token)

    if options.tray or options.notifications:
        try:
            from .desktop import Actions, Desktop
        except ImportError as error:
            log.info(f'No desktop integration: {error}')
        else:
            def set_mode(name):
                fs.mode = FSMode[name]

            def change_autostart(enable):
                if enable:
                    service.enable(options.mountpoint)
                else:
                    service.disable()

            async def do_logout():
                from .cloud.api import ask_question
                from .cloud.logout import REMINDER, logout as forget
                confirmed = await trio.to_thread.run_sync(
                    ask_question, 'Log out of the reMarkable Cloud?\n\n'
                    'This unmounts the folder, stops rM Drive starting at login, and '
                    'forgets the login on this computer.  You will need a new one-time '
                    'code to use rM Drive again.')
                if not confirmed:
                    return
                try:
                    await trio.to_thread.run_sync(service.disable)
                except (OSError, RuntimeError) as error:
                    log.warning(f'Could not turn off autostart: {error}')
                forget()
                status.notify('Logged out of the reMarkable Cloud', REMINDER)
                await trio.sleep(0.5)  # Let the notification go out
                fuse.terminate()

            actions = Actions(open_folder=lambda token=None: open_folder(options.mountpoint, token),
                              folder=options.mountpoint,
                              set_mode=set_mode,
                              get_mode=lambda: str(fs.mode), refresh=fs.refresh,
                              quit=fuse.terminate, get_autostart=service.is_enabled,
                              set_autostart=change_autostart, logout=do_logout,
                              get_update=lambda: status.update,
                              install_update=install_update,
                              check_updates=lambda: check_updates_now(manual=True),
                              get_backups=lambda: _auto_backup[0],
                              set_backups=set_auto_backup,
                              backup_folder=backup_folder,
                              backup_status=backup_status,
                              change_backup_folder=change_backup_folder,
                              open_backup_folder=lambda token=None: open_folder(
                                  str(backup_folder()), token),
                              open_welcome=open_welcome,
                              open_about=lambda token=None: open_folder(PROJECT_URL, token))
            desktop = Desktop(actions, tray=options.tray,
                              notifications=options.notifications)

    async with trio.open_nursery() as nursery:
        running['nursery'] = nursery
        if desktop:
            await nursery.start(desktop.run)
        async def load_then_open():
            await fs.refresh()  # Load the file list straight away
            if options.launch:
                open_folder(options.mountpoint)
            has_display = os.environ.get('DISPLAY') or os.environ.get('WAYLAND_DISPLAY')
            if desktop and options.tray and has_display:
                if welcome_needed(await desktop.tray_available(), first_run()):
                    mark_shown()
                    await open_welcome()

        nursery.start_soon(load_then_open)
        nursery.start_soon(fs.background_refresh)
        nursery.start_soon(check_for_updates)
        _auto_backup[0] = get_config('backup')['auto']
        nursery.start_soon(backup_on_changes)
        if updates.updated_since_last_run():
            status.notify('rM Drive was updated', 'You are using the newest version.')
        await fuse.main()
        nursery.cancel_scope.cancel()


def main():
    from .migrate import migrate
    migrate()  # From RMfuse, the former name; only acts once
    options = parse_args()
    if options.autostart:
        return set_autostart(options)
    if options.menu_entry:
        return set_menu_entry(options)
    if options.logout:
        return logout(options)
    if options.backup is not None:
        from .backup import run_cli
        return run_cli(options.backup or None)
    if options.launch:
        code = launch(options)
        if code is not None:
            return code
    fs = RmApiFS(options.mode)
    fuse_options = set(fuse.default_options)
    fuse_options.add('fsname=rmdrive')
    if options.allow_other:
        fuse_options.add('allow_other')

    # On Macs, don't allow metadata files
    if platform.system() == 'Darwin':
        fuse_options.add('noappledouble')
    # From llfuse; causes problems with fuse3
    fuse_options.discard('nonempty')
    if options.verbose == 1:
        logging.basicConfig(level=logging.INFO)
    elif options.verbose > 1:
        logging.basicConfig(level=logging.DEBUG)
        # Fuse debug is really verbose, so stick that here.
        fuse_options.add('debug')
    # Per-connection details from the HTTP library drown everything else out
    logging.getLogger('httpcore').setLevel(logging.WARNING)

    if not isconnected():
        log.warning('Cannot reach the reMarkable Cloud directly; trying anyway')
    if not os.path.isdir(options.mountpoint):
        try:
            os.mkdir(options.mountpoint)
            log.info(f'Created {options.mountpoint}')
        except OSError as error:
            log.error(f'{options.mountpoint} directory does not exist ({error})')
            return errno.ENOTDIR
    if os.path.ismount(options.mountpoint):
        log.error(f'{options.mountpoint} is a mount point already')
        return errno.EEXIST

    # Trigger getting the client, to prompt for one-time code, if needed
    try:
        get_client_s()
    except (AuthError, ApiError) as error:
        log.error(f'Could not connect to the reMarkable Cloud: {error}')
        return errno.EACCES
    fuse.init(fs, options.mountpoint, fuse_options)
    log.info(f'Mounting on {options.mountpoint}')
    try:
        if is_pyfuse3:
            trio.run(run_pyfuse3, fs, options)
        else:
            fuse.main(workers=1)
    except KeyboardInterrupt:
        log.info('Exiting due to KeyboardInterrupt')
    except Exception:
        log.exception('rmdrive failed')
        return 1
    finally:
        fuse.close()
    if _restart_requested[0]:
        restart_now()
    return 0

if __name__ == '__main__':
    sys.exit(main())

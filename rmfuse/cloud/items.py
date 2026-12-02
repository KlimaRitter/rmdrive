# Copyright 2020-2021 Robert Schroll
# This file is part of RMfuse and is distributed under the MIT license.

"""Documents and folders in the reMarkable Cloud."""

import datetime
import io
import json
import logging
import uuid
import zipfile

import trio

from . import api, cache
from .const import FILE_LIST_VALIDITY, ROOT_ID, TRASH_ID, FileType
from .exceptions import ApiError, ConflictError, RenderError, VirtualItemError
from .const import DOC_ENTRY_TYPE
from .index import (IndexFormatError, blob_hash, doc_entry, file_entry, format_index,
                    index_hash, parse_index)
from .utils import from_ms, now, to_ms

log = logging.getLogger(__name__)

DOCUMENT = 'DocumentType'
TEMPLATE = 'TemplateType'
FOLDER = 'CollectionType'
MAX_COMMIT_ATTEMPTS = 5
RM_HEADER = b'reMarkable .lines file, version='
REFRESH_RETRY_DELAY = datetime.timedelta(seconds=15)


class Tree:
    """The tree of documents and folders, as last read from the cloud."""

    def __init__(self, client):
        self.client = client
        self.root = VirtualFolder('', ROOT_ID)
        self.trash = VirtualFolder('.trash', TRASH_ID, ROOT_ID)
        self.by_id = {ROOT_ID: self.root, TRASH_ID: self.trash}
        self.entries = {}       # ID -> index Entry in the root index
        self.root_hash = None
        self.generation = None
        self.schema = 3
        self.refresh_deadline = None
        self.templates = {}
        self._template_cache = {}  # hash -> parsed template
        self.failed_until = None
        self.last_error = None
        self.refresh_lock = trio.Lock()
        self.commit_lock = trio.Lock()

    # Reading ----------------------------------------------------------------

    async def get_by_id(self, id_):
        async with self.refresh_lock:
            if not self.refresh_deadline or now() > self.refresh_deadline:
                if self.failed_until and now() < self.failed_until:
                    # A refresh just failed; don't hammer the cloud.  Use what
                    # we have, if anything.
                    if self.root_hash is None:
                        raise self.last_error
                else:
                    try:
                        await self._refresh()
                        self.failed_until = None
                    except ApiError as error:
                        self.last_error = error
                        self.failed_until = now() + REFRESH_RETRY_DELAY
                        if self.root_hash is None:
                            raise
                        log.warning(f'Could not refresh file list; using old one: {error}')
        return self.by_id[id_]

    async def refresh(self):
        async with self.refresh_lock:
            await self._refresh()

    async def _refresh(self):
        hash_, generation, schema = await self.client.get_root()
        self.generation = generation
        if hash_ != self.root_hash:
            log.info('Loading file list from the cloud')
            if hash_:
                file_schema, entries = parse_index(await self.client.get_blob(
                    hash_, [self.client.root_filename] + [
                        n for n in api.ROOT_INDEX_NAMES if n != self.client.root_filename],
                    True))
            else:  # A brand-new, empty account
                file_schema, entries = (schema or 3), []
            self.schema = schema or file_schema
            await self._load_items(entries)
            self.root_hash = hash_
        self.refresh_deadline = now() + FILE_LIST_VALIDITY

    async def _load_items(self, entries):
        old = self.by_id
        new = {ROOT_ID: self.root, TRASH_ID: self.trash}
        new_entries = {}

        async def load(entry):
            existing = old.get(entry.id)
            if existing is not None and getattr(existing, 'hash', None) == entry.hash:
                new[entry.id] = existing
                return
            try:
                item = await self._load_item(entry)
            except (ApiError, IndexFormatError, ValueError) as error:
                log.error(f'Could not load item {entry.id}: {error}')
                return
            if item is not None:
                new[entry.id] = item

        async with trio.open_nursery() as nursery:
            for entry in entries:
                if entry.type != DOC_ENTRY_TYPE:
                    log.debug(f'Skipping unexpected root entry {entry.line()}')
                    continue
                new_entries[entry.id] = entry
                nursery.start_soon(load, entry)

        # Page templates (from reMarkable Methods, or made by the user) are
        # kept for drawing pages, not shown as files.
        self.templates = {id_: item for id_, item in new.items()
                          if isinstance(item, CloudTemplate)}
        for id_ in self.templates:
            del new[id_]

        self.root.children = []
        self.trash.children = []
        for item in new.values():
            if isinstance(item, Folder) and not isinstance(item, VirtualFolder):
                item.children = []
        for item in new.values():
            if item.id == ROOT_ID:
                continue
            parent = new.get(item.parent)
            if not isinstance(parent, Folder) or parent is item:
                # reMarkable treats items with missing parents as in root
                parent = self.root
            parent.children.append(item)

        self.by_id = new
        self.entries = new_entries

    async def _load_item(self, entry):
        _, files = parse_index(await self.client.get_blob(
            entry.hash, f'{entry.id}.docSchema', True))
        meta_name = f'{entry.id}.metadata'
        meta_entry = next((f for f in files if f.id == meta_name), None)
        if meta_entry is None:
            log.warning(f'Item {entry.id} has no metadata; skipping')
            return None
        metadata = json.loads(await self.client.get_blob(meta_entry.hash, meta_name, True))
        if metadata.get('deleted'):
            return None
        return Item.from_cloud(self, entry.id, entry.hash, files, metadata)

    # Page templates ------------------------------------------------------------

    def templates_fingerprint(self):
        """Changes whenever a template in the cloud changes."""
        return sorted((t.id, t.hash) for t in self.templates.values())

    async def template_definitions(self):
        """Return {name: parsed template} for the templates in the cloud,
        under every name a page might use for them: the item's ID, its name
        in the cloud, and the name inside the template."""
        result = {}
        for item in list(self.templates.values()):
            parsed = self._template_cache.get(item.hash)
            if parsed is None:
                try:
                    parsed = await item.definition()
                except (ApiError, ValueError) as error:
                    log.warning(f'Could not load template {item.name!r}: {error}')
                    continue
                self._template_cache[item.hash] = parsed
            for key in (item.id, item.name, parsed.get('name')):
                if key:
                    result.setdefault(key, parsed)
        return result

    # Writing ----------------------------------------------------------------

    async def upload_index(self, entries, filename, index_id='.'):
        """Upload an index of `entries`, returning its hash."""
        data = format_index(entries, self.schema, index_id)
        hash_ = index_hash(entries)
        try:
            await self.client.put_blob(hash_, data, filename)
        except ApiError as error:
            # Should the server want indices addressed by the hash of their
            # text, rather than of their entries, try that instead.
            if error.response is None or error.response.status_code != 400:
                raise
            log.debug(f'Index upload rejected; retrying with content hash')
            hash_ = blob_hash(data)
            await self.client.put_blob(hash_, data, filename)
        return hash_

    async def upload_item(self, item_id, files):
        """Upload `files`, a dict of name -> bytes or index Entry (for files
        already in the cloud), as the contents of `item_id`.  Returns the
        root index entry for the item."""
        entries = []
        async with trio.open_nursery() as nursery:
            for name, value in files.items():
                if isinstance(value, bytes):
                    entry = file_entry(name, value)
                    nursery.start_soon(self.client.put_blob, entry.hash, value, name)
                else:
                    entry = value
                entries.append(entry)
        hash_ = await self.upload_index(entries, f'{item_id}.docSchema', item_id)
        return doc_entry(item_id, hash_, entries, self.schema)

    async def commit(self, make_changes):
        """Update the root index.

        `make_changes` is an async function that returns a dict of item ID
        -> new root Entry (or None, to remove the item).  It is called with
        the tree freshly loaded, and called again if another client changes
        the cloud before we can update it.
        """
        async with self.commit_lock:
            for _ in range(MAX_COMMIT_ATTEMPTS):
                await self.refresh()
                changes = await make_changes()
                entries = dict(self.entries)
                for id_, entry in changes.items():
                    if entry is None:
                        entries.pop(id_, None)
                    else:
                        entries[id_] = entry
                root_hash = await self.upload_index(list(entries.values()), self.client.root_filename)
                try:
                    await self.client.put_root(root_hash, self.generation)
                except ConflictError:
                    log.info('Cloud changed while updating; trying again')
                    continue
                await self.refresh()
                return
            raise ApiError('Could not update the cloud; it keeps changing underneath us')


_tree = None


async def get_tree():
    global _tree
    client = await api.get_client()
    if _tree is None or _tree.client is not client:
        _tree = Tree(client)
    return _tree


def reset_tree():
    global _tree
    _tree = None


async def invalidate_cache():
    (await get_tree()).refresh_deadline = None


class Item:

    @staticmethod
    async def get_by_id(id_):
        return await (await get_tree()).get_by_id(id_)

    @staticmethod
    def from_cloud(tree, id_, hash_, files, metadata):
        type_ = metadata.get('type')
        if type_ == DOCUMENT:
            return Document(tree, id_, hash_, files, metadata)
        if type_ == FOLDER:
            return Folder(tree, id_, hash_, files, metadata)
        if type_ == TEMPLATE:
            return CloudTemplate(tree, id_, hash_, files, metadata)
        else:
            log.warning(f'Skipping {id_} of unknown type {type_!r}')
        return None

    @classmethod
    def new(cls, name, parent_id):
        type_ = DOCUMENT if issubclass(cls, Document) else FOLDER
        stamp = to_ms(now())
        metadata = {
            'createdTime': stamp,
            'deleted': False,
            'lastModified': stamp,
            'lastOpened': '0',
            'lastOpenedPage': 0,
            'metadatamodified': False,
            'modified': False,
            'parent': parent_id,
            'pinned': False,
            'synced': True,
            'type': type_,
            'version': 0,
            'visibleName': name,
        }
        return cls(None, str(uuid.uuid4()), None, [], metadata)

    def __init__(self, tree, id_, hash_, files, metadata):
        self._tree = tree
        self._id = id_
        self.hash = hash_
        self.files = files
        self.metadata = metadata
        self._lock = trio.Lock()

    @property
    def name(self):
        return self.metadata.get('visibleName', '')

    @name.setter
    def name(self, value):
        self.metadata['visibleName'] = value

    @property
    def id(self):
        return self._id

    @property
    def parent(self):
        return self.metadata.get('parent', ROOT_ID)

    @parent.setter
    def parent(self, value):
        self.metadata['parent'] = value

    @property
    def mtime(self):
        return from_ms(self.metadata.get('lastModified'))

    @property
    def virtual(self):
        return False

    def describe(self):
        return {
            'id': self.id,
            'hash': self.hash,
            'metadata': self.metadata,
            'files': [{'name': f.id, 'hash': f.hash, 'size': f.size} for f in self.files],
        }

    def __repr__(self):
        return f'<{self.__class__.__name__} "{self.name}">'

    async def _tree_(self):
        if self._tree is None:
            self._tree = await get_tree()
        return self._tree

    def _file(self, name):
        return next((f for f in self.files if f.id == name), None)

    def _metadata_bytes(self):
        return json.dumps(self.metadata, indent=4).encode('utf-8')

    async def _commit_files(self, new_files):
        """Replace files in this item and update the root.  `new_files` maps
        file name to bytes; other files are kept."""
        tree = await self._tree_()

        async def changes():
            current = tree.by_id.get(self.id)
            files = {f.id: f for f in (current.files if current else self.files)}
            files.update(new_files)
            entry = await tree.upload_item(self.id, files)
            return {self.id: entry}

        await tree.commit(changes)
        current = tree.by_id.get(self.id)
        if current is not None and current is not self:
            self.hash, self.files = current.hash, current.files

    async def update_metadata(self):
        if self.virtual:
            raise VirtualItemError('Cannot update virtual items')
        async with self._lock:
            self.metadata['lastModified'] = to_ms(now())
            self.metadata['metadatamodified'] = True
            try:
                await self._commit_files({f'{self.id}.metadata': self._metadata_bytes()})
            except BaseException:
                # Our metadata no longer matches the cloud; reload it next time.
                self.hash = None
                tree = await self._tree_()
                tree.root_hash = None
                tree.refresh_deadline = None
                raise

    async def delete(self):
        if self.virtual:
            raise VirtualItemError('Cannot delete virtual items')

        tree = await self._tree_()
        folder = self
        while folder.parent not in (None, ROOT_ID):
            if folder.parent == TRASH_ID:
                # Already in the trash, so remove it from the cloud
                async with self._lock:
                    async def changes():
                        return {self.id: None}
                    await tree.commit(changes)
                return
            folder = tree.by_id.get(folder.parent)
            if folder is None:
                break

        self.parent = TRASH_ID
        await self.update_metadata()


class Document(Item):

    def _source_file(self):
        for ext in ('epub', 'pdf'):
            entry = self._file(f'{self.id}.{ext}')
            if entry is not None:
                return FileType[ext], entry
        return FileType.notes, None

    async def type(self):
        return self._source_file()[0]

    async def size(self):
        type_, entry = self._source_file()
        if entry is not None:
            return entry.size
        return await self.raw_size()

    async def _download_files(self, files=None):
        tree = await self._tree_()
        files = self.files if files is None else files
        results = {}

        async def fetch(entry):
            results[entry.id] = await tree.client.get_blob(entry.hash, entry.id)

        async with trio.open_nursery() as nursery:
            for entry in files:
                nursery.start_soon(fetch, entry)
        return results

    async def raw_size(self):
        # Our zip files are not compressed, so we can compute their size.
        size = 22  # End of central directory
        for entry in self.files:
            name_len = len(entry.id.encode('utf-8'))
            size += 30 + 46 + 2 * name_len + entry.size
        return size

    async def raw(self):
        """The document as a zip file, as the old cloud API provided it."""
        contents = await self._download_files()
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, 'w', zipfile.ZIP_STORED) as zf:
            for entry in self.files:
                # Zip files can't hold dates before 1980
                stamp = max(self.mtime.timetuple()[:6], (1980, 1, 1, 0, 0, 0))
                info = zipfile.ZipInfo(entry.id, date_time=stamp)
                zf.writestr(info, contents[entry.id])
        buf.seek(0)
        return buf

    async def contents(self):
        type_, entry = self._source_file()
        if entry is None:
            return await self.raw()
        tree = await self._tree_()
        return io.BytesIO(await tree.client.get_blob(entry.hash, entry.id))

    async def upload(self, new_contents, type_):
        if type_ not in (FileType.pdf, FileType.epub):
            raise TypeError(f'Cannot upload file of type {type_}')

        content = {
            'coverPageNumber': 0,
            'extraMetadata': {},
            'fileType': str(type_),
            'lastOpenedPage': 0,
            'lineHeight': -1,
            'margins': 125,
            'orientation': 'portrait',
            'pageCount': 0,
            'textScale': 1,
            'transform': {},
        }
        self.metadata['lastModified'] = to_ms(now())
        async with self._lock:
            await self._commit_files({
                f'{self.id}.metadata': self._metadata_bytes(),
                f'{self.id}.content': json.dumps(content, indent=4).encode('utf-8'),
                f'{self.id}.pagedata': b'',
                f'{self.id}.{type_}': new_contents.read(),
            })

    async def import_raw(self, data: bytes):
        """Upload a whole document from a zip of its files (as shown in raw
        mode, or a .rmdoc exported by reMarkable's apps), handwriting and
        all.  The files are renamed to this document's ID, and the name and
        folder are this document's."""
        files = read_raw_document(data)
        old_id = files.pop(None)
        renamed = {}
        for name, contents in files.items():
            renamed[self.id + name[len(old_id):]] = contents

        meta_name = f'{self.id}.metadata'
        metadata = {}
        if meta_name in renamed:
            try:
                metadata = json.loads(renamed[meta_name])
            except ValueError:
                metadata = {}
        if metadata.get('type', DOCUMENT) != DOCUMENT:
            raise ValueError('only documents can be imported, not folders')
        for key in ('deleted', 'metadatamodified', 'modified'):
            metadata.pop(key, None)
        metadata.update({
            'visibleName': self.name,
            'parent': self.parent,
            'type': DOCUMENT,
            'lastModified': metadata.get('lastModified') or to_ms(now()),
        })
        self.metadata.update(metadata)
        renamed[meta_name] = self._metadata_bytes()
        async with self._lock:
            await self._commit_files(renamed)

    async def annotated(self, **render_kw):
        try:
            from .. import compat  # noqa: F401  (lets rmrl import on new setuptools)
            from rmrl import render
        except ImportError as error:
            raise RenderError(f'rmrl is needed to render annotated documents: {error}')

        if 'progress_cb' not in render_kw:
            render_kw['progress_cb'] = (
                lambda pct: log.info(f'Rendering {self}: {pct:0.1f}%'))

        contents = await self._download_files()
        source = MemorySource(self.id, contents)

        from .. import render as v6
        if v6.needs_new_renderer(self.id, contents):
            # Written by reMarkable software 3.0 or later
            progress = render_kw['progress_cb']

            alpha = render_kw.get('template_alpha', 0.3)
            cloud_templates = await (await self._tree_()).template_definitions()

            def render_func():
                return v6.render(self.id, contents, progress, alpha, cloud_templates)

            try:
                output = await trio.to_thread.run_sync(render_func)
            except Exception as error:
                if f'{self.id}.pdf' in contents:
                    log.error(f'Failed to render annotations of {self} ({error}); '
                              'showing it without them')
                    return io.BytesIO(contents[f'{self.id}.pdf'])
                raise RenderError(f'Failed to render {self}: {error}') from error
            output.seek(0, 2)
            cache.set_property(self.hash, 'annotated_size', output.tell())
            output.seek(0)
            return output

        def render_func():
            return render(source, **render_kw)

        try:
            output = await trio.to_thread.run_sync(render_func)
        except Exception as error:
            # rmrl has trouble with some documents (empty notebooks, for
            # one); our own renderer handles old pages too.
            log.info(f'rmrl could not render {self} ({error}); trying again')
            progress = render_kw['progress_cb']
            try:
                cloud_templates = await (await self._tree_()).template_definitions()
                output = await trio.to_thread.run_sync(
                    lambda: v6.render(self.id, contents, progress,
                                      render_kw.get('template_alpha', 0.3), cloud_templates))
            except Exception as error2:
                raise RenderError(f'Failed to render {self}: {error2}') from error2
        if not isinstance(output, io.BytesIO):
            output = io.BytesIO(output.read())
        output.seek(0, 2)
        cache.set_property(self.hash, 'annotated_size', output.tell())
        output.seek(0)
        return output

    async def annotated_size(self):
        size = cache.get_property(self.hash, 'annotated_size') if self.hash else None
        if size is not None:
            return size
        return await self.size()


def read_raw_document(data: bytes):
    """Read a zip of a document's files.  Returns {file name: contents},
    plus the document's ID under the key None.  Raises ValueError if this
    isn't a reMarkable document."""
    try:
        zf = zipfile.ZipFile(io.BytesIO(data))
    except zipfile.BadZipFile:
        raise ValueError('not a zip file')
    names = [n for n in zf.namelist() if not n.endswith('/')]
    contents = [n for n in names if n.endswith('.content') and '/' not in n]
    if len(contents) != 1:
        raise ValueError('not a reMarkable document (no .content file)')
    doc_id = contents[0][:-len('.content')]
    files = {}
    for name in names:
        if not (name.startswith(doc_id + '.') or name.startswith(doc_id + '/')):
            log.debug(f'Skipping {name} in imported document')
            continue
        if '..' in name.split('/'):
            raise ValueError(f'unsafe file name {name!r}')
        files[name] = zf.read(name)
    files[None] = doc_id
    return files


class CloudTemplate(Item):
    """A page template stored in the cloud, as a .template file."""

    async def definition(self):
        entry = next((f for f in self.files if f.id.endswith('.template')), None)
        if entry is None:
            raise ValueError('no .template file')
        tree = await self._tree_()
        data = json.loads(await tree.client.get_blob(entry.hash, entry.id, True))
        if not isinstance(data, dict) or not isinstance(data.get('items'), list):
            raise ValueError('not a template')
        return data


class MemorySource:
    """An rmrl source for a document held in memory."""

    def __init__(self, doc_id, files):
        self.doc_id = doc_id
        self.files = dict(files)
        content_name = f'{doc_id}.content'
        if content_name in self.files:
            self.files[content_name] = self._normalize_content(self.files[content_name])

    @staticmethod
    def _normalize_content(data):
        # Newer software lists pages in 'cPages' rather than 'pages'.
        try:
            content = json.loads(data or b'{}')
        except ValueError:
            return data
        if 'pages' not in content and isinstance(content.get('cPages'), dict):
            content['pages'] = [
                page['id'] for page in content['cPages'].get('pages', [])
                if not (page.get('deleted') or {}).get('value')]
        return json.dumps(content).encode('utf-8')

    def format_name(self, name):
        return name.format(ID=self.doc_id)

    def exists(self, fn):
        return self.format_name(fn) in self.files

    def open(self, fn, mode='r'):
        data = self.files[self.format_name(fn)]
        if 'b' in mode:
            return io.BytesIO(data)
        return io.StringIO(data.decode('utf-8'))


class Folder(Item):

    def __init__(self, *args, **kw):
        super().__init__(*args, **kw)
        self.children = []

    async def upload(self):
        async with self._lock:
            await self._commit_files({
                f'{self.id}.metadata': self._metadata_bytes(),
                f'{self.id}.content': b'{}',
            })


class VirtualFolder(Folder):

    def __init__(self, name, id_, parent_id=None):
        self._name = name
        self._id = id_
        self._parent = parent_id
        self.hash = None
        self.files = []
        self.metadata = {}
        self.children = []

    @property
    def name(self):
        return self._name

    @property
    def parent(self):
        return self._parent

    @property
    def mtime(self):
        return now()

    @property
    def virtual(self):
        return True

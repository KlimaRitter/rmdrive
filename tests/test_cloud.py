import io
import json
import zipfile

import pytest
import trio

from rmdrive.cloud import api, cache, items
from rmdrive.cloud.const import ROOT_ID, TRASH_ID, FileType
from rmdrive.cloud.exceptions import AuthError, RenderError
from rmdrive.cloud.index import Entry, format_index, index_hash, parse_index
from rmdrive.cloud.items import Document, Folder, Item, invalidate_cache

from .fakecloud import FakeCloud
from .v6pages import line as v6line, page as v6page

V6_PAGE = b'reMarkable .lines file, version=6          ' + b'\0' * 20
V5_EMPTY_PAGE = (b'reMarkable .lines file, version=5          '
                 + (0).to_bytes(4, 'little'))  # zero layers


@pytest.fixture(autouse=True)
def isolated(tmp_path, monkeypatch):
    monkeypatch.setenv('RMDRIVE_CACHE_FILE', str(tmp_path / 'cache.db'))
    monkeypatch.setenv('RMDRIVE_RENDER_CACHE', str(tmp_path / 'rendered'))
    cache.reset()
    yield
    cache.reset()
    api.set_client(None)
    items.reset_tree()


@pytest.fixture(params=[3, 4])
def cloud(request, tmp_path):
    fake = FakeCloud(schema=request.param)
    fake.install(tmp_path)
    return fake


def run(afunc, *args):
    return trio.run(afunc, *args)


def reload(cloud, tmp_path):
    """Start over with a fresh client, as if rmdrive were restarted."""
    cache.reset()
    cloud.install(tmp_path)


# Index files ------------------------------------------------------------------

@pytest.mark.parametrize('schema', [3, 4])
def test_index_roundtrip(schema):
    entries = [Entry('ab' * 32, '0', 'b.pdf', 0, 10), Entry('cd' * 32, '0', 'a.metadata', 0, 5)]
    data = format_index(entries, schema, 'doc')
    parsed_schema, parsed = parse_index(data)
    assert parsed_schema == schema
    assert [e.id for e in parsed] == ['a.metadata', 'b.pdf']  # Sorted
    if schema == 4:
        assert data.decode().splitlines()[1] == '0:doc:2:15'


def test_index_hash_uses_child_hashes_in_id_order():
    a = Entry('00' * 32, '0', 'a', 0, 1)
    b = Entry('11' * 32, '0', 'b', 0, 1)
    assert index_hash([b, a]) == index_hash([a, b])
    assert index_hash([a, b]) != index_hash([Entry(b.hash, '0', 'a', 0, 1),
                                             Entry(a.hash, '0', 'b', 0, 1)])


# Reading ----------------------------------------------------------------------

def test_listing(cloud):
    folder_id = cloud.add_folder('Books')
    pdf_id = cloud.add_pdf('Paper', parent=folder_id)
    cloud.add_item('Notes', 'DocumentType', files={'{ID}.content': b'{}'})
    cloud.add_pdf('Old', parent=TRASH_ID)
    cloud.add_item('Deleted', 'DocumentType', deleted=True)
    cloud.add_pdf('Orphan', parent='no-such-folder')

    async def main():
        root = await Item.get_by_id(ROOT_ID)
        names = sorted(c.name for c in root.children)
        assert names == ['.trash', 'Books', 'Notes', 'Orphan']
        books = await Item.get_by_id(folder_id)
        assert isinstance(books, Folder)
        assert [c.name for c in books.children] == ['Paper']
        paper = await Item.get_by_id(pdf_id)
        assert isinstance(paper, Document)
        assert paper.parent == folder_id
        assert paper.mtime.year == 2023
        assert await paper.type() == FileType.pdf
        assert await paper.size() == len(b'%PDF-1.4 fake')
        trash = await Item.get_by_id(TRASH_ID)
        assert [c.name for c in trash.children] == ['Old']
    run(main)


def test_contents_and_raw(cloud):
    pdf_id = cloud.add_pdf('Paper', data=b'%PDF-1.7 hello',
                           extra={'{ID}/page1.rm': V5_EMPTY_PAGE})

    async def main():
        doc = await Item.get_by_id(pdf_id)
        assert (await doc.contents()).read() == b'%PDF-1.7 hello'
        raw = await doc.raw()
        data = raw.getvalue()
        assert len(data) == await doc.raw_size()
        with zipfile.ZipFile(io.BytesIO(data)) as zf:
            assert sorted(zf.namelist()) == sorted(
                [f'{pdf_id}.metadata', f'{pdf_id}.content', f'{pdf_id}.pdf',
                 f'{pdf_id}/page1.rm'])
            assert zf.read(f'{pdf_id}.pdf') == b'%PDF-1.7 hello'
    run(main)


def test_notebook_type(cloud):
    nb_id = cloud.add_item('Notes', 'DocumentType',
                           files={'{ID}.content': b'{}', '{ID}/p.rm': V6_PAGE})

    async def main():
        doc = await Item.get_by_id(nb_id)
        assert await doc.type() == FileType.notes
        assert await doc.size() == await doc.raw_size()
    run(main)


def test_metadata_blobs_are_cached(cloud, tmp_path):
    for i in range(5):
        cloud.add_pdf(f'Doc {i}')

    run(Item.get_by_id, ROOT_ID)
    first = len(cloud.requests)
    api.set_client(None)
    items.reset_tree()
    cloud.install(tmp_path)  # New client, same disk cache
    cloud.requests.clear()
    run(Item.get_by_id, ROOT_ID)
    # Only the root needs to be fetched; everything else is cached
    gets = [url for method, url in cloud.requests if method == 'GET']
    assert len(gets) == 1, gets
    assert first > 5


def test_refresh_picks_up_changes(cloud):
    async def main():
        root = await Item.get_by_id(ROOT_ID)
        assert [c.name for c in root.children] == ['.trash']
        cloud.add_pdf('New')
        await invalidate_cache()
        root = await Item.get_by_id(ROOT_ID)
        assert sorted(c.name for c in root.children) == ['.trash', 'New']
    run(main)


# Writing ----------------------------------------------------------------------

def test_upload_pdf(cloud, tmp_path):
    folder_id = cloud.add_folder('Inbox')

    async def main():
        doc = Document.new('Uploaded', folder_id)
        await doc.upload(io.BytesIO(b'%PDF-1.5 new file'), FileType.pdf)
        return doc.id
    doc_id = run(main)

    found_id, metadata, contents = cloud.by_name('Uploaded')
    assert found_id == doc_id
    assert metadata['parent'] == folder_id
    assert metadata['type'] == 'DocumentType'
    assert contents[f'{doc_id}.pdf'] == b'%PDF-1.5 new file'
    assert json.loads(contents[f'{doc_id}.content'])['fileType'] == 'pdf'

    reload(cloud, tmp_path)

    async def check():
        doc = await Item.get_by_id(doc_id)
        assert doc.name == 'Uploaded'
        assert (await doc.contents()).read() == b'%PDF-1.5 new file'
    run(check)


def test_mkdir(cloud):
    async def main():
        folder = Folder.new('Projects', ROOT_ID)
        await folder.upload()
        root = await Item.get_by_id(ROOT_ID)
        assert 'Projects' in [c.name for c in root.children]
    run(main)
    _, metadata, _ = cloud.by_name('Projects')
    assert metadata['type'] == 'CollectionType'


def test_rename_and_move(cloud):
    folder_id = cloud.add_folder('Dest')
    pdf_id = cloud.add_pdf('Before', extra={'{ID}/page.rm': V5_EMPTY_PAGE})

    async def main():
        doc = await Item.get_by_id(pdf_id)
        doc.name = 'After'
        doc.parent = folder_id
        await doc.update_metadata()
        folder = await Item.get_by_id(folder_id)
        assert [c.name for c in folder.children] == ['After']
    run(main)

    _, metadata, contents = cloud.by_name('After')
    assert metadata['parent'] == folder_id
    # The other files are untouched
    assert contents[f'{pdf_id}/page.rm'] == V5_EMPTY_PAGE
    assert contents[f'{pdf_id}.pdf'] == b'%PDF-1.4 fake'


def test_delete_moves_to_trash_then_removes(cloud):
    pdf_id = cloud.add_pdf('Doomed')

    async def main():
        doc = await Item.get_by_id(pdf_id)
        await doc.delete()
        trash = await Item.get_by_id(TRASH_ID)
        assert [c.name for c in trash.children] == ['Doomed']
        assert cloud.by_name('Doomed')[1]['parent'] == TRASH_ID

        doc = await Item.get_by_id(pdf_id)
        await doc.delete()
        trash = await Item.get_by_id(TRASH_ID)
        assert trash.children == []
        with pytest.raises(KeyError):
            await Item.get_by_id(pdf_id)
    run(main)
    assert pdf_id not in cloud.tree()


def test_conflicting_update_is_retried(cloud):
    pdf_id = cloud.add_pdf('Mine')
    # Another client adds a document just before we update the root
    cloud.on_put_root = lambda: cloud.add_pdf('Theirs')

    async def main():
        doc = await Item.get_by_id(pdf_id)
        doc.name = 'Renamed'
        await doc.update_metadata()
    run(main)

    names = sorted(m['visibleName'] for m, _ in cloud.tree().values())
    assert names == ['Renamed', 'Theirs']


def test_failed_update_does_not_leave_stale_state(cloud, monkeypatch):
    pdf_id = cloud.add_pdf('Stable')

    async def main():
        doc = await Item.get_by_id(pdf_id)
        tree = await items.get_tree()

        async def fail(*args):
            raise api.ApiError('boom')
        monkeypatch.setattr(tree.client, 'put_root', fail)
        doc.name = 'Changed'
        with pytest.raises(api.ApiError):
            await doc.update_metadata()
        monkeypatch.undo()
        doc = await Item.get_by_id(pdf_id)
        assert doc.name == 'Stable'
    run(main)


# Rendering ----------------------------------------------------------------------

def test_annotated_unannotated_pdf_passthrough(cloud):
    pdf_id = cloud.add_pdf('Plain', data=b'%PDF-1.4 plain')

    async def main():
        doc = await Item.get_by_id(pdf_id)
        out = await doc.annotated()
        assert out.read() == b'%PDF-1.4 plain'
    run(main)


def test_annotated_bad_pdf_falls_back(cloud):
    # The base "PDF" here is not readable, so annotations can't be added
    pdf_id = cloud.add_pdf('Marked', data=b'%PDF-1.4 base',
                           extra={'{ID}/p1.rm': v6page([v6line([(0, 0), (10, 10)])])})

    async def main():
        doc = await Item.get_by_id(pdf_id)
        assert (await doc.annotated()).read() == b'%PDF-1.4 base'
    run(main)


def test_annotated_new_format_notebook_renders(cloud):
    nb_id = cloud.add_item('Notes', 'DocumentType',
                           files={'{ID}.content': b'{"cPages": {"pages": [{"id": "p1"}]}}',
                                  '{ID}/p1.rm': v6page([v6line([(0, 0), (100, 100)])])})

    async def main():
        doc = await Item.get_by_id(nb_id)
        data = (await doc.annotated()).read()
        assert data.startswith(b'%PDF')
        assert await doc.annotated_size() == len(data)
    run(main)


def test_annotated_old_notebook_renders(cloud):
    content = {'cPages': {'pages': [{'id': 'p1'}, {'id': 'gone', 'deleted': {'value': 1}}]},
               'fileType': 'notebook'}
    nb_id = cloud.add_item('Notes', 'DocumentType',
                           files={'{ID}.content': json.dumps(content).encode(),
                                  '{ID}/p1.rm': V5_EMPTY_PAGE})

    async def main():
        doc = await Item.get_by_id(nb_id)
        out = await doc.annotated(progress_cb=lambda pct: None)
        data = out.read()
        assert data.startswith(b'%PDF')
        assert await doc.annotated_size() == len(data)
    run(main)


# Authentication -----------------------------------------------------------------

def test_register_device(tmp_path):
    fake = FakeCloud()
    client = fake.install(tmp_path, register=False)

    async def main():
        with pytest.raises(AuthError):
            await client.register_device('badcode')
        await client.register_device('goodcode')
        assert client.config['devicetoken'].startswith('device-')
        await Item.get_by_id(ROOT_ID)
    run(main)
    saved = json.loads((tmp_path / 'auth.json').read_text())
    assert saved['devicetoken'].startswith('device-')
    assert (tmp_path / 'auth.json').stat().st_mode & 0o077 == 0


def test_expired_user_token_is_renewed(cloud):
    async def main():
        await Item.get_by_id(ROOT_ID)
        cloud.user_tokens.clear()  # Server forgets our token
        await invalidate_cache()
        await Item.get_by_id(ROOT_ID)
    run(main)
    token_requests = [u for _, u in cloud.requests if 'user/new' in u]
    assert len(token_requests) == 2


@pytest.mark.parametrize('root_name', ['root.docSchema', 'roothash'])
def test_root_index_name_is_discovered(tmp_path, root_name):
    fake = FakeCloud()
    fake.root_name = root_name
    fake.add_pdf('Doc')
    fake.install(tmp_path)

    async def main():
        root = await Item.get_by_id(ROOT_ID)
        assert sorted(c.name for c in root.children) == ['.trash', 'Doc']
        folder = Folder.new('New', ROOT_ID)
        await folder.upload()
    run(main)
    assert fake.blob_names[fake.root_hash] == root_name


def test_checkhash(cloud, capsys):
    from rmdrive.cloud import checkhash
    cloud.add_pdf('Doc')
    run(checkhash.main)
    assert 'RESULT: entries-hash everywhere' in capsys.readouterr().out


def test_menu_entry(tmp_path, monkeypatch):
    from rmdrive import service
    monkeypatch.setenv('XDG_DATA_HOME', str(tmp_path))
    entry = service.install_menu_entry()
    text = entry.read_text()
    assert 'Name=reMarkable Cloud' in text and '--launch' in text and 'Icon=rmdrive' in text
    assert service.icon_path().read_text().startswith('<svg')
    service.remove_menu_entry()
    assert not entry.exists() and not service.icon_path().exists()


def test_import_raw_roundtrip(cloud):
    folder_id = cloud.add_folder('Elsewhere')
    src_id = cloud.add_pdf('Marked', data=b'%PDF-1.4 base', extra={
        '{ID}/p1.rm': v6page([v6line([(0, 0), (10, 10)])]),
        '{ID}.pagedata': b'Blank\n'})

    async def main():
        src = await Item.get_by_id(src_id)
        raw = (await src.raw()).getvalue()
        copy = Document.new('Marked copy', folder_id)
        await copy.import_raw(raw)
        return copy.id
    new_id = run(main)

    assert new_id != src_id
    _, src_meta, src_files = cloud.by_name('Marked')
    found_id, meta, files = cloud.by_name('Marked copy')
    assert found_id == new_id
    assert meta['parent'] == folder_id and meta['type'] == 'DocumentType'
    # Every file came along, renamed to the new ID
    assert sorted(f.replace(new_id, 'ID') for f in files) == \
        sorted(f.replace(src_id, 'ID') for f in src_files)
    assert files[f'{new_id}/p1.rm'] == src_files[f'{src_id}/p1.rm']
    assert files[f'{new_id}.pdf'] == b'%PDF-1.4 base'


@pytest.mark.parametrize('contents', [b'not a zip', None])
def test_import_raw_rejects_non_documents(cloud, contents):
    if contents is None:  # A zip, but not of a reMarkable document
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, 'w') as zf:
            zf.writestr('readme.txt', 'hello')
        contents = buf.getvalue()

    async def main():
        with pytest.raises(ValueError):
            await Document.new('Bad', ROOT_ID).import_raw(contents)
    run(main)
    assert cloud.tree() == {}


def test_logout_forgets_login_and_cache(tmp_path, monkeypatch):
    import rmdrive.cloud.config as config_mod
    from rmdrive.cloud.logout import logout
    auth = tmp_path / 'auth.json'
    legacy = tmp_path / 'rmcl.json'
    monkeypatch.setenv('RMDRIVE_AUTH_FILE', str(auth))
    monkeypatch.setattr(config_mod, 'LEGACY_CONFIG_FILE', legacy)
    auth.write_text('{"devicetoken": "secret", "usertoken": "x"}')
    legacy.write_text('{"devicetoken": "old secret", "other": 1}')
    cache.set_blob('abc', b'document names')

    removed = logout()

    assert not auth.exists()
    assert json.loads(legacy.read_text()) == {'other': 1}
    assert not (tmp_path / 'cache.db').exists()
    assert auth in removed
    assert cache.get_blob('abc') is None  # And the cache still works afterwards


def test_slow_open_notifies(monkeypatch):
    pytest.importorskip('pyfuse3')
    from rmdrive import fuse as rfuse
    from rmdrive.config import FSMode
    from rmdrive.status import status

    class SlowDoc:
        name = 'Big notebook'

        def __init__(self, delay):
            self.delay = delay

        async def annotated(self, **kw):
            await trio.sleep(self.delay)
            return io.BytesIO(b'%PDF')

        async def type(self):
            return FileType.notes

    notes = []
    monkeypatch.setattr(status, 'notifiers', [lambda title, body, urgent, sound=None: notes.append(title)])
    monkeypatch.setattr(rfuse, 'SLOW_OPEN_SECONDS', 0.05)
    fs = rfuse.RmApiFS(FSMode.annot)

    async def main():
        assert (await fs._load_with_notice(SlowDoc(0))).read() == b'%PDF'
        assert notes == []  # Quick: no notifications
        await fs._load_with_notice(SlowDoc(0.2))
    run(main)
    assert notes == ['Opening "Big notebook"…', '"Big notebook" is ready']


def test_reopening_reuses_contents(monkeypatch):
    pytest.importorskip('pyfuse3')
    from rmdrive import fuse as rfuse
    from rmdrive.config import FSMode
    from rmdrive.status import status

    class CountingDoc:
        id = 'doc'
        hash = 'h1'
        name = 'Big notebook'
        loads = 0

        async def annotated(self, **kw):
            CountingDoc.loads += 1
            await trio.sleep(0.2)
            return io.BytesIO(b'%PDF rendered')

        async def type(self):
            return FileType.notes

    notes = []
    monkeypatch.setattr(status, 'notifiers', [lambda title, body, urgent, sound=None: notes.append(title)])
    monkeypatch.setattr(rfuse, 'SLOW_OPEN_SECONDS', 0.05)
    fs = rfuse.RmApiFS(FSMode.annot)
    doc = CountingDoc()

    async def main():
        results = []

        async def open_once():
            results.append((await fs._load_shared(doc)).read())
        async with trio.open_nursery() as nursery:  # Two opens at the same time
            nursery.start_soon(open_once)
            nursery.start_soon(open_once)
        assert results == [b'%PDF rendered'] * 2

        # Close it, and open it again straight away
        fs.read_buffers[7] = io.BytesIO(b'%PDF rendered')
        fs._read_keys[7] = fs._cache_key(doc)
        fs._remember(7, fs.read_buffers.pop(7))
        assert (await fs._load_shared(doc)).read() == b'%PDF rendered'

        # A changed document is loaded afresh
        doc.hash = 'h2'
        await fs._load_shared(doc)
    run(main)
    assert CountingDoc.loads == 2
    assert notes.count('Opening "Big notebook"…') == 2


# Documents kept on disk -----------------------------------------------------------

class _Doc:
    """A stand-in document that counts how often it is rendered."""
    name = 'Notebook'

    def __init__(self, id_='doc', hash_='h1'):
        self.id = id_
        self.hash = hash_
        self.loads = 0

    async def annotated(self, **kw):
        self.loads += 1
        return io.BytesIO(b'%PDF rendered ' + self.hash.encode())

    async def contents(self):
        self.loads += 1
        return io.BytesIO(b'%PDF original')

    async def type(self):
        return FileType.notes

    def describe(self):
        return {'id': self.id}


def test_rendered_documents_are_kept_on_disk(tmp_path):
    pytest.importorskip('pyfuse3')
    from rmdrive import rendercache
    from rmdrive.config import FSMode
    from rmdrive.fuse import RmApiFS

    doc = _Doc()

    async def open_with_fresh_fs(mode=FSMode.annot):
        fs = RmApiFS(mode)  # As if rmdrive had restarted
        return (await fs._load_shared(doc)).read()

    assert run(open_with_fresh_fs) == b'%PDF rendered h1'
    assert run(open_with_fresh_fs) == b'%PDF rendered h1'
    assert doc.loads == 1  # The second time came from disk
    assert len(list(rendercache.cache_dir().glob('*.bin'))) == 1

    doc.hash = 'h2'  # Changed on the tablet
    assert run(open_with_fresh_fs) == b'%PDF rendered h2'
    assert doc.loads == 2

    # Metadata is never kept on disk
    assert run(open_with_fresh_fs, FSMode.meta) != b''
    assert len(list(rendercache.cache_dir().glob('*.bin'))) == 2


def test_render_settings_are_part_of_the_key():
    from rmdrive import rendercache
    a = rendercache.make_key('h', 'annot', {'template_alpha': 0.3})
    b = rendercache.make_key('h', 'annot', {'template_alpha': 0.5})
    c = rendercache.make_key('h', 'orig', {'template_alpha': 0.3})
    assert len({a, b, c}) == 3
    assert rendercache.make_key(None, 'annot') is None


def test_document_cache_keeps_to_its_size_limit():
    import os, time
    from rmdrive import rendercache
    past = time.time() - 1000
    for i in range(5):
        rendercache.put(f'k{i}', b'x' * 1000, max_bytes=10_000)
        os.utime(rendercache._path(f'k{i}'), (past + i, past + i))
    assert rendercache.get('k0') is not None  # Using k0 makes it the most recent
    rendercache.put('big', b'y' * 3000, max_bytes=5_000)
    kept = sorted(p.stem for p in rendercache.cache_dir().glob('*.bin'))
    assert kept == ['big', 'k0', 'k4']  # The least recently used went first
    rendercache.put('huge', b'z' * 6000, max_bytes=5_000)  # Too big to keep at all
    assert rendercache.get('huge') is None


def test_logout_clears_saved_documents(tmp_path, monkeypatch):
    from rmdrive import rendercache
    from rmdrive.cloud.logout import logout
    monkeypatch.setenv('RMDRIVE_AUTH_FILE', str(tmp_path / 'auth.json'))
    rendercache.put('k', b'notes', max_bytes=1000)
    logout()
    assert not rendercache.cache_dir().exists()


def test_kernel_is_told_to_recheck_soon():
    pytest.importorskip('pyfuse3')
    from rmdrive import fuse as rfuse
    from rmdrive.config import FSMode
    fs = rfuse.RmApiFS(FSMode.annot)
    entry = run(fs._getattr, 2)  # The .mode file
    assert entry.attr_timeout == entry.entry_timeout == rfuse.ATTR_TIMEOUT <= 30


def test_listtemplates(cloud, capsys):
    from rmdrive.cloud import listtemplates
    cloud.add_pdf('Not a template')
    cloud.add_item('My planner', 'TemplateType',
                   files={'{ID}.template': b'{"name": "My planner", "items": []}'})
    run(listtemplates.main)
    out = capsys.readouterr().out
    assert "Template 1: 'My planner'" in out
    assert 'file: template' in out and '"name": "My planner"' in out
    assert '1 template(s) in the cloud' in out


def test_templates_from_the_cloud_are_drawn(cloud, tmp_path, monkeypatch):
    pymupdf = pytest.importorskip('pymupdf')
    monkeypatch.setenv('XDG_DATA_HOME', str(tmp_path / 'no-template-files'))
    stripes = {'name': 'Stripes', 'items': [{
        'type': 'group', 'boundingBox': {'x': 0, 'y': 0, 'width': 'templateWidth', 'height': 20},
        'repeat': {'rows': 'down'},
        'children': [{'type': 'path', 'fillColor': '#000000', 'strokeColor': '#00000000',
                      'data': ['M', 0, 0, 'L', 'parentWidth', 0, 'L', 'parentWidth', 10,
                               'L', 0, 10, 'Z']}]}]}
    tpl_id = cloud.add_item('My stripes', 'TemplateType',
                            files={'{ID}.template': json.dumps(stripes).encode(),
                                   '{ID}.content': b'{}'})
    nb_id = cloud.add_item('Notes', 'DocumentType', files={
        '{ID}.content': json.dumps({'cPages': {'pages': [
            {'id': 'a', 'template': {'value': 'My stripes'}},   # by name in the cloud
            {'id': 'b', 'template': {'value': 'Stripes'}},      # by the template's own name
            {'id': 'c', 'template': {'value': tpl_id}}]}}).encode()})

    async def main():
        root = await Item.get_by_id(ROOT_ID)
        assert sorted(c.name for c in root.children) == ['.trash', 'Notes']  # Not a file
        tree = await items.get_tree()
        assert [t for t, _ in tree.templates_fingerprint()] == [tpl_id]
        doc = await Item.get_by_id(nb_id)
        return (await doc.annotated(template_alpha=1.0)).read()
    pdf = run(main)
    for page in pymupdf.open(stream=pdf, filetype='pdf'):
        pix = page.get_pixmap(dpi=226)
        dark = [pix.samples[(y * pix.width + 700) * pix.n] < 128 for y in range(40)]
        assert dark[2] and not dark[12] and dark[22], 'stripes missing'


def test_new_drawing_code_redraws_saved_documents(monkeypatch):
    pytest.importorskip('pyfuse3')
    from rmdrive import render as render_mod
    from rmdrive.config import FSMode
    from rmdrive.fuse import RmApiFS

    doc = _Doc()
    fs = RmApiFS(FSMode.annot)
    before = fs._disk_key(doc)
    assert fs._disk_key(doc) == before  # Stable while nothing changes
    monkeypatch.setattr(render_mod, '_FINGERPRINT', 'a-newer-renderer')
    assert fs._disk_key(doc) != before
    # Raw files don't depend on the renderer
    raw = RmApiFS(FSMode.raw)
    key = raw._disk_key(doc)
    monkeypatch.setattr(render_mod, '_FINGERPRINT', 'yet-another')
    assert raw._disk_key(doc) == key

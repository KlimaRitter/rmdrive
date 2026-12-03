"""Tests through a real FUSE mount, as a file manager would use it."""

import os
import shutil
import subprocess
import threading
import time

import pytest

pyfuse3 = pytest.importorskip('pyfuse3')
pytestmark = pytest.mark.skipif(not os.path.exists('/dev/fuse') or not shutil.which('fusermount3'),
                                reason='needs FUSE')

import trio  # noqa: E402

from rmdrive.cloud import api, cache, items  # noqa: E402
from rmdrive.config import FSMode  # noqa: E402
from rmdrive.fuse import RmApiFS  # noqa: E402

from .fakecloud import FakeCloud  # noqa: E402


@pytest.fixture
def mounted(tmp_path, monkeypatch):
    monkeypatch.setenv('RMDRIVE_CACHE_FILE', str(tmp_path / 'cache.db'))
    monkeypatch.setenv('RMDRIVE_RENDER_CACHE', str(tmp_path / 'rendered'))
    cache.reset()
    cloud = FakeCloud()
    cloud.install(tmp_path)
    mnt = tmp_path / 'mnt'
    mnt.mkdir()
    fs = RmApiFS(FSMode.annot)
    try:
        pyfuse3.init(fs, str(mnt), set(pyfuse3.default_options))
    except RuntimeError as error:
        pytest.skip(f'Cannot mount: {error}')
    thread = threading.Thread(target=lambda: trio.run(pyfuse3.main), daemon=True)
    thread.start()
    time.sleep(0.3)

    def refresh():
        trio.run(items.invalidate_cache)

    yield cloud, mnt, refresh
    subprocess.run(['fusermount3', '-u', str(mnt)])
    thread.join(timeout=5)
    pyfuse3.close(unmount=False)
    api.set_client(None)
    items.reset_tree()
    cache.reset()


def test_file_manager_basics(mounted, tmp_path):
    cloud, mnt, refresh = mounted
    folder = cloud.add_folder('Mathe')
    cloud.add_pdf('Brüche 1/2', parent=folder)
    cloud.add_pdf('Same', parent=folder)
    cloud.add_pdf('Same', parent=folder)
    cloud.add_pdf('Already.pdf', parent=folder)
    cloud.add_folder('.Trash-1000')  # Left over from an old file manager
    refresh()

    assert sorted(os.listdir(mnt)) == ['.mode', '.trash', 'Mathe']
    assert sorted(os.listdir(mnt / 'Mathe')) == [
        'Already.pdf', 'Brüche 1∕2.pdf', 'Same (2).pdf', 'Same.pdf']
    assert os.statvfs(mnt).f_namemax == 255  # GNOME needs this to create folders

    # Upload, including the chmod that cp does straight after closing
    src = tmp_path / 'in.pdf'
    src.write_bytes(b'%PDF-1.4 new')
    shutil.copy(src, mnt / 'Mathe' / 'New.pdf')
    os.mkdir(mnt / 'Mathe' / 'Sub')
    with pytest.raises(PermissionError):
        open(mnt / 'notes.txt', 'w')
    names = sorted(m['visibleName'] for m, _ in cloud.tree().values())
    assert 'New' in names and 'Sub' in names


def test_copy_raw_document_between_folders(mounted, tmp_path):
    cloud, mnt, refresh = mounted
    cloud.add_pdf('Notes', data=b'%PDF-1.4 notes', extra={'{ID}/p.rm': b'page data'})
    cloud.add_folder('Copies')
    refresh()
    (mnt / '.mode').write_text('raw')
    shutil.copy(mnt / 'Notes.zip', tmp_path / 'Notes.rmdoc')
    shutil.copy(tmp_path / 'Notes.rmdoc', mnt / 'Copies' / 'Notes again.rmdoc')
    (mnt / '.mode').write_text('annot')
    _, meta, files = cloud.by_name('Notes again')
    assert sorted(f.split('.', 1)[-1] if '/' not in f else 'page' for f in files) == \
        ['content', 'metadata', 'page', 'pdf']


@pytest.mark.skipif(not shutil.which('gio'), reason='needs gio')
def test_desktop_trash_moves_to_remarkable_trash(mounted):
    cloud, mnt, refresh = mounted
    cloud.add_pdf('Doc')
    cloud.add_folder('Folder')
    refresh()
    for name in ('Doc.pdf', 'Folder'):
        result = subprocess.run(['gio', 'trash', str(mnt / name)],
                                capture_output=True, text=True)
        assert result.returncode == 0, result.stderr
    assert sorted(os.listdir(mnt)) == ['.mode', '.trash']
    trashed = sorted(m['visibleName'] for m, _ in cloud.tree().values()
                     if m['parent'] == 'trash')
    assert trashed == ['Doc', 'Folder']


def test_original_files_open_as_they_are(mounted):
    cloud, mnt, refresh = mounted
    cloud.add_pdf('Paper', data=b'%PDF-1.4 original')
    refresh()
    (mnt / '.mode').write_text('orig')
    assert (mnt / 'Paper.pdf').read_bytes() == b'%PDF-1.4 original'

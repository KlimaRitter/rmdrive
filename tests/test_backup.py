import json
import zipfile

import pytest
import trio

from rmfuse import backup
from rmfuse.cloud import api, cache, items
from rmfuse.cloud.const import TRASH_ID

from .fakecloud import FakeCloud


@pytest.fixture
def cloud(tmp_path, monkeypatch):
    monkeypatch.setenv('RMFUSE_CACHE_FILE', str(tmp_path / 'cache.db'))
    cache.reset()
    fake = FakeCloud()
    fake.install(tmp_path)
    yield fake
    cache.reset()
    api.set_client(None)
    items.reset_tree()


def run_backup(dest):
    async def go():
        await items.invalidate_cache()
        return await backup.backup(dest)
    return trio.run(go)


def downloads(cloud):
    return sum(1 for method, url in cloud.requests if method == 'GET' and '.pdf' in url)


def test_backup_is_incremental(cloud, tmp_path):
    dest = tmp_path / 'backup'
    school = cloud.add_folder('School')
    cloud.add_pdf('Plan', b'%PDF one', parent=school)
    cloud.add_pdf('Plan', b'%PDF two', parent=school)     # Same name
    cloud.add_pdf('A/B', b'%PDF slash')
    cloud.add_pdf('Old', b'%PDF trash', parent=TRASH_ID)

    result = run_backup(dest)
    assert (result.saved, result.unchanged, result.failed) == (3, 0, [])
    assert sorted(p.relative_to(dest).as_posix() for p in dest.rglob('*.zip')) == [
        'A∕B.zip', 'School/Plan (2).zip', 'School/Plan.zip']
    with zipfile.ZipFile(dest / 'A∕B.zip') as zf:
        assert any(n.endswith('.pdf') for n in zf.namelist())
    assert len(json.loads((dest / backup.MANIFEST).read_text())) == 3

    # Nothing changed: nothing is downloaded
    cloud.requests.clear()
    result = run_backup(dest)
    assert (result.saved, result.unchanged) == (0, 3)
    assert downloads(cloud) == 0

    # A changed document is saved again; a renamed one is moved
    id_, _, _ = cloud.by_name('A/B')
    cloud.add_pdf('Renamed', b'%PDF slash')
    cloud.set_root([e for e in cloud.root_entries() if e.id != id_])
    cloud.add_pdf('New', b'%PDF new', parent=school)
    result = run_backup(dest)
    assert result.saved == 2  # Renamed counts as new here (new id), and New
    # Documents gone from the cloud stay in the backup
    assert (dest / 'A∕B.zip').exists()
    assert (dest / 'School' / 'New.zip').exists()


def test_backup_follows_renames(cloud, tmp_path):
    dest = tmp_path / 'backup'
    doc = cloud.add_pdf('First', b'%PDF x')
    run_backup(dest)
    # Rename in the cloud: same files, so no download
    cloud.add_item('Second', 'DocumentType', '', {
        '{ID}.content': json.dumps({'fileType': 'pdf'}).encode(),
        '{ID}.pdf': b'%PDF x'}, id_=doc)
    cloud.requests.clear()
    result = run_backup(dest)
    assert result.moved + result.saved == 1
    assert (dest / 'Second.zip').exists()
    assert not (dest / 'First.zip').exists()


def test_renamed_folder_moves_without_downloading(cloud, tmp_path):
    dest = tmp_path / 'backup'
    folder = cloud.add_folder('Maths')
    cloud.add_pdf('Notes', b'%PDF m', parent=folder)
    run_backup(dest)
    cloud.add_item('Math', 'CollectionType', '', {'{ID}.content': b'{}'}, id_=folder)
    cloud.requests.clear()
    result = run_backup(dest)
    assert (result.moved, result.saved) == (1, 0)
    assert downloads(cloud) == 0
    assert (dest / 'Math' / 'Notes.zip').exists()
    assert not (dest / 'Maths' / 'Notes.zip').exists()


def test_schedule():
    day = 24 * 3600
    assert backup.seconds_until_due(24, None, 1000) == 120          # Never backed up
    assert backup.seconds_until_due(24, 1000, 1000 + 3600) == day - 3600
    assert backup.seconds_until_due(24, 1000, 1000 + 2 * day) == 120  # Overdue


def test_last_backup_is_read_from_the_folder(cloud, tmp_path):
    dest = tmp_path / 'backup'
    assert backup.last_backup(dest) is None
    cloud.add_pdf('X')
    run_backup(dest)
    assert backup.last_backup(dest) is not None

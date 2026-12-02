import json
import zipfile

import pytest
import trio
import trio.testing

from rmdrive import backup
from rmdrive.cloud import api, cache, items
from rmdrive.cloud.const import TRASH_ID

from .fakecloud import FakeCloud


@pytest.fixture
def cloud(tmp_path, monkeypatch):
    monkeypatch.setenv('RMDRIVE_CACHE_FILE', str(tmp_path / 'cache.db'))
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



def test_result_records_the_cloud_state(cloud, tmp_path):
    cloud.add_pdf('X')
    result = run_backup(tmp_path / 'backup')
    assert result.root_hash == cloud.root_hash


def test_backs_up_only_after_changes(monkeypatch):
    fuse = pytest.importorskip('rmdrive.fuse')
    from rmdrive.backup import Result
    state = {'root': 'a'}
    runs = []

    class Tree:
        @property
        def root_hash(self):
            return state['root']

    async def get_tree():
        return Tree()

    async def back_up_now(quiet=False):
        runs.append(state['root'])
        result = Result()
        result.root_hash = state['root']
        return result

    monkeypatch.setattr(items, 'get_tree', get_tree)
    monkeypatch.setattr(fuse, 'back_up_now', back_up_now)
    from rmdrive import preferences
    monkeypatch.setattr(preferences, 'refresh_seconds', lambda: 1)

    async def main():
        async with trio.open_nursery() as nursery:
            nursery.start_soon(fuse.backup_on_changes)
            await trio.sleep(3.5)          # No changes: one backup only
            state['root'] = 'b'
            await trio.sleep(2)
            nursery.cancel_scope.cancel()

    trio.run(main, clock=trio.testing.MockClock(autojump_threshold=0))
    assert runs == ['a', 'b']


def test_set_option_keeps_other_settings(tmp_path, monkeypatch):
    from rmdrive import config
    path = tmp_path / 'config.ini'
    path.write_text('[mount]\nrefresh_seconds = 120\n')
    monkeypatch.setattr(config, 'CONFIG_FILE', path)
    config.set_option('backup', 'auto', False)
    assert config.get_config('backup')['auto'] is False
    assert config.get_config('mount')['refresh_seconds'] == 120
    config.set_option('backup', 'auto', True)
    assert config.get_config('backup')['auto'] is True


def test_task_progress_from_a_thread():
    from rmdrive.status import Status, current_task
    st = Status()
    seen = []
    st.listeners.append(lambda: seen.append(st.activities))

    async def main():
        with st.busy('Opening X') as task:
            assert current_task.get() is task
            await trio.to_thread.run_sync(task.set_from_thread, 'Opening X · 50%')
            task.set_from_thread('Opening X · 90%')   # From the loop itself
        assert current_task.get() is None

    trio.run(main)
    assert ['Opening X · 50%'] in seen and ['Opening X · 90%'] in seen
    assert st.activities == []


def test_ago(monkeypatch):
    from rmdrive import desktop
    monkeypatch.setattr(desktop.time, 'time', lambda: 1_000_000_000)
    assert desktop.ago(1_000_000_000 - 30) == 'just now'
    assert desktop.ago(1_000_000_000 - 300) == '5 min ago'
    assert desktop.ago(1_000_000_000 - 3 * 3600) == '3 h ago'
    assert desktop.ago(1_000_000_000 - 5 * 86400).endswith('2001')

import json
import sys

import httpx
import pytest
import trio

from rmdrive import updates

INFO = {'repo': 'https://github.com/KlimaRitter/rmdrive.git', 'branch': 'master',
        'commit': 'a' * 40, 'dir': '/x'}


def fake_github(newest, ahead=3, status='ahead'):
    def handler(request):
        if '/commits/' in request.url.path:
            return httpx.Response(200, json={'sha': newest})
        if '/compare/' in request.url.path:
            return httpx.Response(200, json={'status': status, 'ahead_by': ahead})
        return httpx.Response(404)
    return httpx.MockTransport(handler)


def test_repo_names():
    assert updates.github_repo('https://github.com/KlimaRitter/rmdrive.git') == ('KlimaRitter', 'rmdrive')
    assert updates.github_repo('git@github.com:KlimaRitter/rmdrive') == ('KlimaRitter', 'rmdrive')
    assert updates.github_repo('file:///src') is None


def test_update_found():
    found = trio.run(updates.latest, INFO, fake_github('b' * 40))
    assert found == ('b' * 40, 3)


def test_no_update():
    assert trio.run(updates.latest, INFO, fake_github('a' * 40)) is None
    # A newer local version (e.g. a test install) isn't offered a "downgrade"
    assert trio.run(updates.latest, INFO, fake_github('b' * 40, 0, 'behind')) is None


def test_install_info_and_version_change(tmp_path, monkeypatch):
    monkeypatch.setattr(sys, 'prefix', str(tmp_path))
    monkeypatch.setenv('XDG_CACHE_HOME', str(tmp_path / 'cache'))
    import importlib, xdg
    assert updates.install_info() is None
    (tmp_path / 'rmdrive-install.json').write_text(json.dumps(INFO))
    assert updates.install_info()['commit'] == 'a' * 40
    monkeypatch.setattr(updates, 'last_seen_file', lambda: tmp_path / 'last-version')
    assert updates.updated_since_last_run() is False   # First run
    assert updates.updated_since_last_run() is False   # Same version
    (tmp_path / 'rmdrive-install.json').write_text(json.dumps(dict(INFO, commit='c' * 40)))
    assert updates.updated_since_last_run() is True


def test_check_now_reports_the_result(monkeypatch):
    """Checking from the menu always says what came of it; the automatic
    check only speaks up about a new update, once."""
    pytest.importorskip('pyfuse3')
    from rmdrive import fuse
    from rmdrive.status import Status
    st = Status()
    said = []
    st.notifiers.append(lambda title, body, urgent, sound: said.append(title))
    monkeypatch.setattr(fuse, 'status', st)
    monkeypatch.setattr(fuse.updates, 'install_info', lambda: {'commit': 'a', 'dir': '/x'})
    result = [None]

    async def latest(info):
        return result[0]
    monkeypatch.setattr(fuse.updates, 'latest', latest)
    fuse._announced.clear()

    trio.run(fuse.check_updates_now, True)
    assert said == ['rM Drive is up to date']
    trio.run(fuse.check_updates_now)                 # Automatic: says nothing
    assert said == ['rM Drive is up to date']
    result[0] = ('b' * 40, 2)
    trio.run(fuse.check_updates_now)
    assert said[-1] == 'An update for rM Drive is available' and st.update == ('b' * 40, 2)
    trio.run(fuse.check_updates_now)                 # Not announced twice
    assert len(said) == 2
    trio.run(fuse.check_updates_now, True)           # But always when asked
    assert len(said) == 3


def test_successful_update_restarts(monkeypatch):
    pytest.importorskip('pyfuse3')
    from rmdrive import fuse
    from rmdrive.status import Status

    class Process:
        returncode = 0

        def communicate(self):
            return b'', None
    stopped = []
    monkeypatch.setattr(fuse, 'status', Status())
    monkeypatch.setattr(fuse.updates, 'start_update', Process)
    monkeypatch.setattr(fuse.fuse, 'terminate', lambda: stopped.append(True))
    fuse._restart_requested[0] = False
    trio.run(fuse.install_update)
    assert stopped == [True] and fuse._restart_requested[0]
    fuse._restart_requested[0] = False


def test_first_check_is_soon():
    assert updates.FIRST_CHECK_SECONDS <= 10

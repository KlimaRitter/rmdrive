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

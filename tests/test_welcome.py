"""The welcome page (served on 127.0.0.1), the welcome dialogs, and the
settings they change."""

import json
import os
import stat
import sys

import httpx
import pytest
import trio
import trio.testing

from rmfuse import config, preferences, welcome, welcome_dialogs


class FakePreferences:
    def __init__(self):
        self.settings = {'mode': 'annot', 'mountpoint': '/home/u/remarkable',
                         'backup_auto': True, 'backup_folder': '/home/u/reMarkable-backup',
                         'last_backup': 'No backup yet', 'autostart': False,
                         'autostart_available': True, 'refresh_seconds': 60,
                         'check_updates': True, 'version': 'test'}
        self.applied = []

    def current(self):
        return dict(self.settings)

    async def apply(self, changes):
        if 'backup_folder' in changes and not changes['backup_folder'].startswith('/'):
            raise ValueError('The backup folder must be a full path')
        self.applied.append(changes)
        self.settings.update(changes)
        return self.current()


def with_server(test):
    prefs = FakePreferences()
    opened = []
    server = welcome.WelcomeServer(prefs, open_folder=lambda: opened.append('folder'))

    async def main():
        async with trio.open_nursery() as nursery:
            url = await server.start(nursery)
            async with httpx.AsyncClient(base_url=f'http://127.0.0.1:{server.port}') as client:
                await test(client, server, url)
            nursery.cancel_scope.cancel()

    trio.run(main)
    return prefs, opened


def test_page_needs_the_key():
    async def test(client, server, url):
        assert url.startswith('http://127.0.0.1:') and server.key in url
        resp = await client.get(url)
        assert resp.status_code == 200
        page = resp.text
        assert 'Welcome to RMfuse' in page
        assert '/*RMFUSE_DATA*/null' not in page and server.key in page
        assert "frame-ancestors 'none'" in resp.headers['content-security-policy']
        assert (await client.get('/?key=wrong')).status_code == 403
        assert (await client.get('/')).status_code == 403
        # Other host names are refused (DNS rebinding)
        resp = await client.get(url, headers={'host': f'evil.example:{server.port}'})
        assert resp.status_code == 403

    with_server(test)


def test_assets():
    async def test(client, server, url):
        for name in ('files.png', 'annotations.png', 'tray.png', 'rmfuse.svg'):
            resp = await client.get(f'/assets/{name}')
            assert resp.status_code == 200, name
        assert (await client.get('/assets/index.html')).status_code == 404
        assert (await client.get('/assets/..%2Fwelcome.py')).status_code == 404
        assert (await client.get('/assets/nothing.png')).status_code == 404

    with_server(test)


def test_api():
    async def test(client, server, url):
        key = {'x-rmfuse-key': server.key}
        resp = await client.post('/api/save', json={'mode': 'raw'})
        assert resp.status_code == 403                       # No key
        resp = await client.post('/api/save', content='mode=raw', headers=key)
        assert resp.status_code == 400                       # Not JSON (no simple forms)
        resp = await client.post('/api/save', json={'mode': 'raw'}, headers=key)
        assert resp.status_code == 200 and resp.json()['mode'] == 'raw'
        resp = await client.post('/api/save', json={'backup_folder': 'relative'}, headers=key)
        assert resp.status_code == 400 and 'full path' in resp.json()['error']
        resp = await client.post('/api/settings', json={}, headers=key)
        assert resp.json()['mode'] == 'raw'
        assert (await client.post('/api/open-folder', json={}, headers=key)).status_code == 200
        assert (await client.get('/api/settings', headers=key)).status_code == 405

    prefs, opened = with_server(test)
    assert prefs.applied == [{'mode': 'raw'}]
    assert opened == ['folder']


def test_stops_when_idle(monkeypatch):
    monkeypatch.setattr(welcome, 'IDLE_SECONDS', 0.5)
    server = welcome.WelcomeServer(FakePreferences())

    async def main():
        async with trio.open_nursery() as nursery:
            await server.start(nursery)
            assert server.port
            await trio.sleep(70)
            assert server.port is None and server.url is None

    trio.run(main, clock=trio.testing.MockClock(autojump_threshold=0))


# Preferences ----------------------------------------------------------------

@pytest.fixture
def config_file(tmp_path, monkeypatch):
    path = tmp_path / 'config.ini'
    monkeypatch.setattr(config, 'CONFIG_FILE', path)
    from rmfuse import service
    autostart = []
    monkeypatch.setattr(service, 'is_enabled', lambda: bool(autostart and autostart[-1]))
    monkeypatch.setattr(service, 'enable', lambda mountpoint: autostart.append(True))
    monkeypatch.setattr(service, 'disable', lambda: autostart.append(False))
    return path, autostart


def test_preferences_save_and_apply(config_file, tmp_path):
    path, autostart = config_file

    class FS:
        mode = None

    class Backups:
        enabled = True
        calls = []

        def set_enabled(self, on, quiet=False):
            self.enabled = on
            self.calls.append(('enabled', on, quiet))

        def folder_changed(self):
            self.calls.append('folder')

    fs, backups = FS(), Backups()
    prefs = preferences.Preferences(fs, '/home/u/remarkable', backups)
    assert preferences.first_run()
    result = trio.run(prefs.apply, {
        'mode': 'orig', 'refresh_seconds': 10, 'check_updates': False,
        'backup_folder': str(tmp_path / 'bk'), 'backup_auto': False, 'autostart': True,
        'version': 'ignored'})
    assert str(fs.mode) == 'orig'
    assert result['mode'] == 'orig'
    assert config.get_config('mount')['refresh_seconds'] == 30   # At least 30
    assert result['check_updates'] is False
    assert result['backup_folder'] == str(tmp_path / 'bk')
    assert backups.calls == ['folder', ('enabled', False, True)]
    assert autostart == [True] and result['autostart'] is True
    assert not preferences.first_run()
    with pytest.raises(ValueError):
        trio.run(prefs.apply, {'mode': 'nonsense'})
    with pytest.raises(ValueError):
        trio.run(prefs.apply, {'backup_folder': 'not/absolute'})
    trio.run(prefs.apply, {'refresh_seconds': 0})
    assert preferences.refresh_seconds() is None


# Dialogs --------------------------------------------------------------------

FAKE_ZENITY = r'''#!{python}
import json, os, sys
log = os.environ['ZENITY_LOG']
answers = json.loads(os.environ['ZENITY_ANSWERS'])
with open(log, 'a') as f:
    f.write(json.dumps(sys.argv[1:]) + '\n')
n = sum(1 for _ in open(log)) - 1
code, out = answers[n] if n < len(answers) else (1, '')
print(out)
sys.exit(code)
'''


@pytest.fixture
def zenity(tmp_path, monkeypatch):
    bindir = tmp_path / 'bin'
    bindir.mkdir()
    script = bindir / 'zenity'
    script.write_text(FAKE_ZENITY.replace('{python}', sys.executable))
    script.chmod(script.stat().st_mode | stat.S_IEXEC)
    monkeypatch.setenv('PATH', f'{bindir}{os.pathsep}{os.environ["PATH"]}')
    log = tmp_path / 'zenity.log'
    monkeypatch.setenv('ZENITY_LOG', str(log))

    def run(answers, choose=None):
        monkeypatch.setenv('ZENITY_ANSWERS', json.dumps(answers))
        if log.exists():
            log.unlink()
        result = welcome_dialogs.ask(FakePreferences().current(), choose)
        calls = [json.loads(line) for line in log.read_text().splitlines()]
        return result, calls
    return run


def test_dialogs_all_steps(zenity):
    assert welcome_dialogs.available()
    (changes, open_after), calls = zenity([
        (0, ''),                              # Welcome: Next
        (0, 'raw'),                           # Mode
        (0, ''),                              # Keep backups
        (1, 'Choose another…'),               # Choose another folder
        (0, 'No|Every 5 minutes|No'),         # Starting and syncing
        (0, ''),                              # Open the folder
    ], choose=lambda title, start: '/media/usb/backup')
    assert changes == {'mode': 'raw', 'backup_auto': True, 'backup_folder': '/media/usb/backup',
                       'autostart': False, 'refresh_seconds': 300, 'check_updates': False}
    assert open_after is True
    assert len(calls) == 6
    assert '--radiolist' in calls[1] and 'TRUE' in calls[1]          # Current mode preselected
    assert '.zip' in calls[2][-1]                                     # Backups are explained
    assert '--combo-values=No|Yes' in calls[4]                       # Current answer first


def test_dialogs_stop_when_closed(zenity):
    (changes, open_after), calls = zenity([(1, '')])
    assert (changes, open_after) == ({}, False) and len(calls) == 1
    (changes, open_after), calls = zenity([(0, ''), (0, 'orig'), (1, '')])
    # "No backups" turns them off, then the next step was closed
    assert changes == {'mode': 'orig', 'backup_auto': False}
    assert not open_after


def test_dialogs_escape_markup(zenity, monkeypatch):
    prefs = FakePreferences()
    prefs.settings['mountpoint'] = '/home/<b>&me'
    monkeypatch.setattr(FakePreferences, 'current', lambda self: prefs.settings)
    _, calls = zenity([(0, ''), (1, '')])
    assert '/home/&lt;b&gt;&amp;me' in calls[0][-1]

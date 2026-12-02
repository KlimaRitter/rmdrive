"""The welcome page (served on 127.0.0.1) and the settings it changes."""


import httpx
import pytest
import trio
import trio.testing

from rmdrive import config, preferences, welcome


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
        assert 'Welcome to rM Drive' in page
        assert '/*RMDRIVE_DATA*/null' not in page and server.key in page
        assert "frame-ancestors 'none'" in resp.headers['content-security-policy']
        assert "font-src 'self'" in resp.headers['content-security-policy']
        assert (await client.get('/?key=wrong')).status_code == 403
        assert (await client.get('/')).status_code == 403
        # Other host names are refused (DNS rebinding)
        resp = await client.get(url, headers={'host': f'evil.example:{server.port}'})
        assert resp.status_code == 403

    with_server(test)


def test_assets():
    async def test(client, server, url):
        for name in ('files.png', 'annotations.png', 'tray.png', 'rmdrive.svg',
                     'source-serif-4-latin-600-normal.woff2'):
            resp = await client.get(f'/assets/{name}')
            assert resp.status_code == 200, name
        assert (await client.get('/assets/index.html')).status_code == 404
        assert (await client.get('/assets/..%2Fwelcome.py')).status_code == 404
        assert (await client.get('/assets/nothing.png')).status_code == 404

    with_server(test)


def test_api():
    async def test(client, server, url):
        key = {'x-rmdrive-key': server.key}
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
    from rmdrive import service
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

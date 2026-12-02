"""Moving an installation over from RMfuse, the former name."""

import json
import subprocess

import pytest

from rmdrive import backup, migrate, updates


@pytest.fixture
def home(tmp_path, monkeypatch):
    config, cache, data = tmp_path / 'config', tmp_path / 'cache', tmp_path / 'data'
    for d in (config, cache, data):
        d.mkdir()
    monkeypatch.setattr(migrate, 'xdg_config_home', lambda: config)
    monkeypatch.setattr(migrate, 'xdg_cache_home', lambda: cache)
    monkeypatch.setenv('XDG_DATA_HOME', str(data))
    monkeypatch.setenv('HOME', str(tmp_path / 'home'))
    (tmp_path / 'home').mkdir()
    from rmdrive import config as config_mod
    monkeypatch.setattr(config_mod, 'CONFIG_FILE', config / 'rmdrive' / 'config.ini')
    return config, cache, data


def test_settings_and_cache(home):
    config, cache, _ = home
    (config / 'rmfuse').mkdir()
    (config / 'rmfuse' / 'auth.json').write_text('{"devicetoken": "x"}')
    (config / 'rmfuse' / 'config.ini').write_text('[backup]\nauto = false\n')
    (cache / 'rmfuse' / 'rendered').mkdir(parents=True)

    migrate.migrate()
    assert (config / 'rmdrive' / 'auth.json').read_text() == '{"devicetoken": "x"}'
    assert (config / 'rmdrive' / 'config.ini').exists()
    assert not (config / 'rmfuse').exists()
    assert not (cache / 'rmfuse').exists()

    # Never overwrites settings that are already there
    (config / 'rmfuse').mkdir()
    (config / 'rmfuse' / 'auth.json').write_text('old')
    migrate.migrate()
    assert (config / 'rmdrive' / 'auth.json').read_text() == '{"devicetoken": "x"}'


def test_menu_entry(home, monkeypatch):
    _, _, data = home
    (data / 'applications').mkdir()
    (data / 'applications' / 'rmfuse.desktop').write_text('[Desktop Entry]')
    from rmdrive import service
    installed = []
    monkeypatch.setattr(service, 'install_menu_entry', lambda: installed.append(True))
    migrate.migrate()
    assert not (data / 'applications' / 'rmfuse.desktop').exists()
    assert installed == [True]
    migrate.migrate()
    assert installed == [True]  # Only once


def test_autostart(home, monkeypatch):
    config, _, _ = home
    unit = config / 'systemd' / 'user' / 'rmfuse.service'
    unit.parent.mkdir(parents=True)
    unit.write_text('[Service]\nExecStart=/home/u/.local/bin/rmfuse -v "/home/u/tablet"\n')
    calls = []

    def run(cmd, **kw):
        calls.append(cmd[2:])
        out = 'enabled\n' if cmd[2] == 'is-enabled' else ''
        return subprocess.CompletedProcess(cmd, 0, stdout=out, stderr='')

    monkeypatch.setattr(migrate.subprocess, 'run', run)
    from rmdrive import service
    enabled = []
    monkeypatch.setattr(service, 'enable', lambda mountpoint, start=False: enabled.append(
        (mountpoint, start)))
    # The old service is running (an update from the old version restarts
    # it): its unit file must stay, so it can be restarted
    monkeypatch.setattr(migrate, '_old_service_running', lambda: True)
    migrate.migrate()
    assert enabled == [('/home/u/tablet', False)]      # Same folder; nothing started
    assert ['disable', 'rmfuse.service'] in calls
    assert unit.exists()

    # The next login, with the new service: the old unit (now disabled) goes
    monkeypatch.setattr(migrate, '_old_service_running', lambda: False)
    monkeypatch.setattr(migrate.subprocess, 'run', lambda cmd, **kw: subprocess.CompletedProcess(
        cmd, 0, stdout='disabled\n' if cmd[2] == 'is-enabled' else '', stderr=''))
    migrate.migrate()
    assert enabled == [('/home/u/tablet', False)]      # Not enabled twice
    assert not unit.exists()


def test_new_default_folder(home, monkeypatch, tmp_path):
    config, _, _ = home
    old = tmp_path / 'home' / 'remarkable'
    old.mkdir()
    unit = config / 'systemd' / 'user' / 'rmfuse.service'
    unit.parent.mkdir(parents=True)
    unit.write_text(f'[Service]\nExecStart=/x/rmfuse -v "{old}"\n')
    monkeypatch.setattr(migrate.subprocess, 'run', lambda cmd, **kw: subprocess.CompletedProcess(
        cmd, 0 if cmd[2] == 'is-enabled' else 3, stdout='enabled\n', stderr=''))
    from rmdrive import service
    enabled = []
    monkeypatch.setattr(service, 'enable', lambda mountpoint, start=False: enabled.append(mountpoint))
    migrate.migrate()
    # The old default becomes ~/reMarkable, shown as "reMarkable" in file managers
    assert enabled == [str(tmp_path / 'home' / 'reMarkable')]
    assert not old.exists()            # It was empty

    # A folder with files in it, or one chosen in the settings, is kept
    old.mkdir()
    (old / 'note.txt').write_text('mine')
    migrate.migrate()
    assert old.exists()


def test_chosen_folder_is_kept(home, tmp_path):
    config, _, _ = home
    old = tmp_path / 'home' / 'remarkable'
    old.mkdir()
    (config / 'rmdrive').mkdir()
    (config / 'rmdrive' / 'config.ini').write_text('[mount]\nmountpoint = ~/remarkable\n')
    migrate.migrate()
    assert old.exists()


def test_backup_list_is_renamed(tmp_path):
    (tmp_path / '.rmfuse-backup.json').write_text(json.dumps({'id': {'hash': 'h', 'path': 'a.zip'}}))
    assert backup.last_backup(tmp_path) is not None
    assert backup.read_manifest(tmp_path) == {'id': {'hash': 'h', 'path': 'a.zip'}}
    assert (tmp_path / '.rmdrive-backup.json').exists()
    assert not (tmp_path / '.rmfuse-backup.json').exists()


def test_old_install_record(tmp_path, monkeypatch):
    monkeypatch.setattr(updates.sys, 'prefix', str(tmp_path))
    (tmp_path / 'rmfuse-install.json').write_text(json.dumps(
        {'repo': 'https://github.com/KlimaRitter/rmfuse.git', 'branch': 'master',
         'commit': 'abc', 'dir': '/home/u/.local/share/rmfuse'}))
    assert updates.install_info()['dir'] == '/home/u/.local/share/rmfuse'
    (tmp_path / 'rmdrive-install.json').write_text(json.dumps(
        {'repo': 'r', 'branch': 'master', 'commit': 'def', 'dir': '/new'}))
    assert updates.install_info()['dir'] == '/new'

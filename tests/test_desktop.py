"""Tests of the tray icon and notifications against a private D-Bus session,
with stand-ins for the tray host and the notification server."""

import os
import shutil
import subprocess

from pathlib import Path

import pytest
import trio
from jeepney import DBusAddress, MatchRule, new_method_call, new_method_return
from jeepney.bus_messages import message_bus
from jeepney.io.trio import open_dbus_router

from rmdrive.status import Status

pytestmark = pytest.mark.skipif(not shutil.which('dbus-daemon'),
                                reason='needs dbus-daemon')


@pytest.fixture
def session_bus(monkeypatch):
    proc = subprocess.Popen(['dbus-daemon', '--session', '--nofork', '--print-address'],
                            stdout=subprocess.PIPE, text=True)
    address = proc.stdout.readline().strip()
    monkeypatch.setenv('DBUS_SESSION_BUS_ADDRESS', address)
    yield address
    proc.terminate()
    proc.wait()


@pytest.fixture
def fresh_status(monkeypatch):
    from rmdrive import desktop, status as status_mod
    st = Status()
    monkeypatch.setattr(status_mod, 'status', st)
    monkeypatch.setattr(desktop, 'status', st)
    return st


class Host:
    """Pretends to be the tray host (StatusNotifierWatcher) and the
    notification daemon."""

    def __init__(self):
        self.items = []
        self.notifications = []
        self.registered = trio.Event()
        self.notified = trio.Event()

    async def run(self, task_status=trio.TASK_STATUS_IGNORED):
        async with open_dbus_router() as router:
            self.router = router
            for name in ('org.kde.StatusNotifierWatcher', 'org.freedesktop.Notifications'):
                await router.send_and_get_reply(message_bus.RequestName(name))
            send, calls = trio.open_memory_channel(20)
            router.filter(MatchRule(type='method_call'), channel=send)
            if True:
                task_status.started()
                async for msg in calls:
                    member = msg.header.fields.get(3)
                    if member == 'RegisterStatusNotifierItem':
                        self.items.append(msg.body[0])
                        await router.send(new_method_return(msg))
                        self.registered.set()
                    elif member == 'Notify':
                        self.notifications.append(list(msg.body[3:5]))
                        await router.send(new_method_return(msg, 'u', (1,)))
                        self.notified.set()

    async def call(self, path, iface, member, sig='', body=()):
        addr = DBusAddress(path, bus_name=self.items[0], interface=iface)
        reply = await self.router.send_and_get_reply(new_method_call(addr, member, sig, body))
        return reply.body


update = [None]


def make_actions(log):
    from rmdrive.desktop import Actions
    mode = ['annot']

    async def refresh():
        log.append('refresh')

    async def logout():
        log.append('logout')

    async def install_update():
        log.append('update')

    async def check_updates():
        log.append('check')

    backups = [True]

    def set_backups(on):
        backups[0] = on
        log.append(f'backups {on}')

    async def open_welcome(token=None):
        log.append(f'welcome {token}')

    return Actions(get_backups=lambda: backups[0], set_backups=set_backups,
                   open_welcome=open_welcome,
                   open_about=lambda token=None: log.append(f'about {token}'),
                   open_folder=lambda token=None: log.append('open'),
                   set_mode=lambda m: (mode.__setitem__(0, m), log.append(f'mode {m}')),
                   get_mode=lambda: mode[0], refresh=refresh,
                   quit=lambda: log.append('quit'),
                   get_autostart=lambda: False, set_autostart=None, logout=logout,
                   get_update=lambda: update[0], install_update=install_update,
                   check_updates=check_updates)


def find(layout, label):
    item_id, props, children = layout
    if props.get('label', ('s', None))[1] == label:
        return layout
    for _, child in children:
        found = find(child, label)
        if found:
            return found
    return None


def test_tray_and_notifications(session_bus, fresh_status):
    from rmdrive import desktop as desktop_mod
    from rmdrive.desktop import Desktop
    log = []

    async def main():
        host = Host()
        async with trio.open_nursery() as nursery:
            await nursery.start(host.run)
            desktop = Desktop(make_actions(log))
            await nursery.start(desktop.run)
            with trio.fail_after(5):
                await host.registered.wait()

            props = (await host.call('/StatusNotifierItem', 'org.freedesktop.DBus.Properties',
                                     'GetAll', 's', ('org.kde.StatusNotifierItem',)))[0]
            assert props['Id'][1] == 'rmdrive'
            assert props['IconName'][1] == 'rmdrive-starting-symbolic'
            assert os.path.exists(os.path.join(props['IconThemePath'][1], 'rmdrive-ok-symbolic.svg'))

            xml = (await host.call('/StatusNotifierItem', 'org.freedesktop.DBus.Introspectable',
                                   'Introspect'))[0]
            assert 'org.kde.StatusNotifierItem' in xml

            # The status shows in the icon, tooltip and menu
            fresh_status.connected()
            with fresh_status.busy('Rendering Notes'):
                await trio.sleep(0.05)
                props = (await host.call('/StatusNotifierItem', 'org.freedesktop.DBus.Properties',
                                         'GetAll', 's', ('org.kde.StatusNotifierItem',)))[0]
                assert props['IconName'][1] == 'rmdrive-busy-symbolic'
                assert props['ToolTip'][1][3] == 'Rendering Notes'
                # Every task gets a line, and its text can change
                with fresh_status.busy('Backing up') as task:
                    task.set('Backing up · 3 of 10 documents')
                    await trio.sleep(0.05)
                    _, layout = await host.call('/MenuBar', 'com.canonical.dbusmenu',
                                                'GetLayout', 'iias', (0, -1, []))
                    labels = [c[1][1].get('label', ('s', ''))[1] for c in layout[2]]
                    assert labels[:2] == ['Rendering Notes', 'Backing up · 3 of 10 documents']
            _, layout = await host.call('/MenuBar', 'com.canonical.dbusmenu', 'GetLayout',
                                        'iias', (0, -1, []))
            assert find(layout, 'Connected')
            original = find(layout, 'Original files')
            assert original[1]['toggle-state'][1] == 0

            # Menu clicks
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (original[0], 'clicked', ('s', ''), 0))
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (find(layout, 'Sync now')[0], 'clicked', ('s', ''), 0))
            await host.call('/StatusNotifierItem', 'org.kde.StatusNotifierItem',
                            'Activate', 'ii', (0, 0))
            await trio.sleep(0.05)
            _, layout = await host.call('/MenuBar', 'com.canonical.dbusmenu', 'GetLayout',
                                        'iias', (0, -1, []))
            assert find(layout, 'Original files')[1]['toggle-state'][1] == 1
            assert log == ['mode orig', 'refresh', 'open']
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (find(layout, 'Log out…')[0], 'clicked', ('s', ''), 0))
            await trio.sleep(0.05)
            assert log[-1] == 'logout'

            # The redesigned menu: icons, settings in a submenu, no metadata mode
            assert find(layout, 'Open reMarkable folder')[1]['icon-name'][1] == 'folder-open-symbolic'
            settings = find(layout, 'Settings')
            labels = [child[1][1].get('label', ('s', ''))[1] for child in settings[2]]
            assert labels[:4] == ['Show documents as', 'PDF with handwriting', 'Original files',
                                  'reMarkable files (.zip)']
            assert 'Start at login' in labels and 'Log out…' in labels
            assert find(layout, 'Metadata') is None
            assert find(layout, 'Install update') is None
            # Without a known update, the menu offers to look for one
            check = find(layout, 'Check for updates')
            assert bytes(check[1]['icon-data'][1]) == \
                (Path(desktop_mod.__file__).parent / 'icons/menu/check-update.png').read_bytes()
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (check[0], 'clicked', ('s', ''), 0))
            await trio.sleep(0.05)
            assert log[-1] == 'check'
            assert find(layout, 'Quit and unmount')[1]['icon-name'][1] == 'media-eject-symbolic'
            assert find(layout, 'Log out…')[1]['icon-name'][1] == 'system-log-out-symbolic'
            assert find(layout, 'Start at login')[1]['icon-name'][1] == 'system-shutdown-symbolic'

            # An update shows up as an entry, which installs it
            update[0] = ('b' * 40, 3)
            fresh_status.synced()
            await trio.sleep(0.05)
            _, layout = await host.call('/MenuBar', 'com.canonical.dbusmenu', 'GetLayout',
                                        'iias', (0, -1, []))
            assert find(layout, 'Connected · synced just now')
            entry = find(layout, 'Install update (3 improvements)')
            assert bytes(entry[1]['icon-data'][1]).startswith(b'\x89PNG')   # Blue icon
            status_line = find(layout, 'Connected · synced just now')
            assert bytes(status_line[1]['icon-data'][1]) == \
                (Path(desktop_mod.__file__).parent / 'icons/menu/status-ok.png').read_bytes()
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (entry[0], 'clicked', ('s', ''), 0))
            await trio.sleep(0.05)
            assert log[-1] == 'update'
            assert find(layout, 'Check for updates') is None   # Install update takes its place
            update[0] = None

            # Backups: a submenu with what happened, a checkmark and the folder
            backups = find(layout, 'Backups')
            labels = [c[1][1].get('label', ('s', ''))[1] for c in backups[2]]
            assert labels == ['No backup yet', '', 'Automatic backups']
            settings = find(layout, 'Settings')
            assert 'Automatic backups' not in [
                c[1][1].get('label', ('s', ''))[1] for c in settings[2]]
            entry = find(layout, 'Automatic backups')
            assert entry[1]['toggle-state'][1] == 1
            assert find(layout, 'Back up now') is None
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (entry[0], 'clicked', ('s', ''), 0))
            _, layout = await host.call('/MenuBar', 'com.canonical.dbusmenu', 'GetLayout',
                                        'iias', (0, -1, []))
            assert find(layout, 'Automatic backups')[1]['toggle-state'][1] == 0
            assert find(layout, 'Automatic backups are off')
            assert log[-1] == 'backups False'

            # The welcome page
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (find(layout, 'Welcome & setup')[0], 'clicked', ('s', ''), 0))
            await trio.sleep(0.05)
            assert log[-1] == 'welcome None'
            welcome = find(layout, 'Welcome & setup')[1]
            assert bytes(welcome['icon-data'][1]) == \
                (Path(desktop_mod.__file__).parent / 'icons/menu/welcome.png').read_bytes()
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (find(layout, 'About rM Drive')[0], 'clicked', ('s', ''), 0))
            await trio.sleep(0.05)
            assert log[-1] == 'about None'
            assert find(layout, 'Welcome & setup (dialogs)…') is None

            # Errors are shown and notified
            fresh_status.error('Cannot reach the reMarkable Cloud')
            with trio.fail_after(5):
                await host.notified.wait()
            assert host.notifications == [['rM Drive problem', 'Cannot reach the reMarkable Cloud']]
            props = (await host.call('/StatusNotifierItem', 'org.freedesktop.DBus.Properties',
                                     'GetAll', 's', ('org.kde.StatusNotifierItem',)))[0]
            assert props['Status'][1] == 'NeedsAttention'

            # The same error isn't repeated
            fresh_status.error('Cannot reach the reMarkable Cloud')
            await trio.sleep(0.1)
            assert len(host.notifications) == 1
            nursery.cancel_scope.cancel()

    trio.run(main)


class FileManager:
    """Pretends to be a file manager offering org.freedesktop.FileManager1."""

    def __init__(self):
        self.shown = []
        self.called = trio.Event()

    async def run(self, task_status=trio.TASK_STATUS_IGNORED):
        async with open_dbus_router() as router:
            await router.send_and_get_reply(message_bus.RequestName('org.freedesktop.FileManager1'))
            send, calls = trio.open_memory_channel(20)
            router.filter(MatchRule(type='method_call', interface='org.freedesktop.FileManager1'),
                          channel=send)
            task_status.started()
            async for msg in calls:
                self.shown.append(msg.body)
                await router.send(new_method_return(msg))
                self.called.set()


@pytest.mark.parametrize('file_manager', [True, False])
def test_open_folder_in_front(session_bus, fresh_status, tmp_path, file_manager):
    """A click hands over the panel's activation token, so the window can
    come to the front: to the file manager over D-Bus, or else to xdg-open."""
    from rmdrive.desktop import Desktop
    opened = []

    async def main():
        host = Host()
        fm = FileManager()
        async with trio.open_nursery() as nursery:
            await nursery.start(host.run)
            if file_manager:
                await nursery.start(fm.run)
            actions = make_actions([])
            actions.folder = str(tmp_path)
            actions.open_folder = opened.append
            actions.backup_folder = lambda: tmp_path / 'backups'
            actions.open_backup_folder = lambda token: opened.append(('backup', token))
            desktop = Desktop(actions)
            await nursery.start(desktop.run)
            with trio.fail_after(5):
                await host.registered.wait()
            item = ('/StatusNotifierItem', 'org.kde.StatusNotifierItem')
            await host.call(*item, 'ProvideXdgActivationToken', 's', ('token-1',))
            await host.call(*item, 'Activate', 'ii', (0, 0))
            await trio.sleep(0.2)
            # A token is used only once
            await host.call(*item, 'Activate', 'ii', (0, 0))
            await trio.sleep(0.2)
            # The backup folder opens the same way, and is made if needed
            _, layout = await host.call('/MenuBar', 'com.canonical.dbusmenu', 'GetLayout',
                                        'iias', (0, -1, []))
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (find(layout, 'Open backup folder')[0], 'clicked', ('s', ''), 0))
            await trio.sleep(0.2)
            assert (tmp_path / 'backups').is_dir()
            nursery.cancel_scope.cancel()
        uri = tmp_path.as_uri()
        if file_manager:
            assert fm.shown[:2] == [([uri], 'token-1'), ([uri], '')]
            assert fm.shown[2] == ([(tmp_path / 'backups').as_uri()], '')
            assert opened == []
        else:
            assert opened == ['token-1', None, ('backup', None)]

    trio.run(main)


def test_open_folder_passes_token(monkeypatch):
    from rmdrive import fuse
    seen = {}
    monkeypatch.setattr(fuse.subprocess, 'Popen',
                        lambda cmd, env=None, **kw: seen.update(cmd=cmd, env=env))
    fuse.open_folder('/x', 'tok')
    assert seen['cmd'] == ['xdg-open', '/x']
    assert seen['env']['XDG_ACTIVATION_TOKEN'] == 'tok'
    assert seen['env']['DESKTOP_STARTUP_ID'] == 'tok'
    fuse.open_folder('/x')
    assert seen['env'] is None


def test_no_session_bus(monkeypatch, fresh_status):
    from rmdrive.desktop import Desktop
    monkeypatch.setenv('DBUS_SESSION_BUS_ADDRESS', 'unix:path=/nonexistent/bus')

    async def main():
        async with trio.open_nursery() as nursery:
            await nursery.start(Desktop(make_actions([])).run)  # Must not raise
            nursery.cancel_scope.cancel()
    trio.run(main)


def test_tray_available(session_bus, fresh_status):
    """tray_available() says whether a tray host shows the icon, without
    making rM Drive wait long when there is none."""
    from rmdrive.desktop import Desktop

    async def main():
        async with trio.open_nursery() as nursery:
            # No tray host on the bus (GNOME without the AppIndicator extension)
            alone = Desktop(make_actions([]))
            await nursery.start(alone.run)
            start = trio.current_time()
            assert await alone.tray_available() is False
            assert trio.current_time() - start < 3
            # With a tray host
            host = Host()
            await nursery.start(host.run)
            shown = Desktop(make_actions([]))
            shown.bus_name = 'org.kde.StatusNotifierItem-test-2'
            await nursery.start(shown.run)
            assert await shown.tray_available() is True
            # --no-tray
            assert await Desktop(make_actions([]), tray=False).tray_available() is False
            nursery.cancel_scope.cancel()

    trio.run(main)


def test_tray_available_without_a_desktop_session(monkeypatch, fresh_status):
    from rmdrive.desktop import Desktop
    monkeypatch.setenv('DBUS_SESSION_BUS_ADDRESS', 'unix:path=/nonexistent/bus')

    async def main():
        async with trio.open_nursery() as nursery:
            desktop = Desktop(make_actions([]))
            await nursery.start(desktop.run)
            start = trio.current_time()
            assert await desktop.tray_available() is False
            assert trio.current_time() - start < 1   # Known at once, no waiting
            nursery.cancel_scope.cancel()

    trio.run(main)


def test_when_the_setup_page_opens():
    fuse = pytest.importorskip('rmdrive.fuse')
    assert fuse.welcome_needed(tray_shown=True, first=True)       # First start
    assert not fuse.welcome_needed(tray_shown=True, first=False)  # Settings are in the tray
    assert fuse.welcome_needed(tray_shown=False, first=False)     # The only way to the settings
    assert fuse.welcome_needed(tray_shown=False, first=True)


def test_desktop_entry_is_found_by_search():
    """The app menu entry carries search words, in English and German."""
    from rmdrive import service
    text = service.desktop_entry_text()
    lines = dict(line.split('=', 1) for line in text.splitlines() if '=' in line)
    assert lines['Name'] == 'rM Drive'
    for word in ('remarkable', 'rmdrive', 'rmfuse', 'tablet', 'notes', 'handwriting', 'backup', 'pdf'):
        assert word in lines['Keywords'].split(';')
    for word in ('Notizen', 'Handschrift', 'Sicherung', 'Ordner'):
        assert word in lines['Keywords[de]'].split(';')
    assert lines['Categories'] == 'Utility;FileTools;'


def test_appimage_keeps_menu_and_login_start_pointing_at_itself(tmp_path, monkeypatch):
    """An AppImage can be moved or replaced by a newer one; the app menu entry
    and the start at login follow it."""
    from rmdrive import service
    monkeypatch.setenv('XDG_DATA_HOME', str(tmp_path / 'data'))
    monkeypatch.setenv('XDG_CONFIG_HOME', str(tmp_path / 'config'))
    calls = []
    monkeypatch.setattr(service, '_systemctl', lambda *args: calls.append(args))
    monkeypatch.setattr(service, '_refresh_menus', lambda: None)

    # Not an AppImage: nothing changes
    monkeypatch.delenv('APPIMAGE', raising=False)
    service.sync_appimage(first_run=True)
    assert not service.desktop_entry_path().exists()

    old = tmp_path / 'Downloads' / 'rM_Drive-0.5.0-x86_64.AppImage'
    old.parent.mkdir()
    old.write_bytes(b'')
    monkeypatch.setenv('APPIMAGE', str(old))
    service.sync_appimage(first_run=True)
    assert f'Exec={old} --launch' in service.desktop_entry_path().read_text()
    service.unit_path().parent.mkdir(parents=True)
    service.unit_path().write_text(service.unit_text(tmp_path / 'reMarkable'))

    new = tmp_path / 'My Apps' / 'rM_Drive-0.6.0-x86_64.AppImage'
    new.parent.mkdir()
    new.write_bytes(b'')
    monkeypatch.setenv('APPIMAGE', str(new))
    service.sync_appimage(first_run=False)
    assert f'Exec="{new}" --launch' in service.desktop_entry_path().read_text()
    unit = service.unit_path().read_text()
    assert f'ExecStart="{new}" -v "{tmp_path / "reMarkable"}"' in unit
    assert calls == [('daemon-reload',)]

    # A removed menu entry stays removed after the first run
    service.desktop_entry_path().unlink()
    service.sync_appimage(first_run=False)
    assert not service.desktop_entry_path().exists()

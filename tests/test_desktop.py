"""Tests of the tray icon and notifications against a private D-Bus session,
with stand-ins for the tray host and the notification server."""

import os
import shutil
import subprocess

import pytest
import trio
from jeepney import DBusAddress, MatchRule, new_method_call, new_method_return
from jeepney.bus_messages import message_bus
from jeepney.io.trio import open_dbus_router

from rmfuse.status import Status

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
    from rmfuse import desktop, status as status_mod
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


def make_actions(log):
    from rmfuse.desktop import Actions
    mode = ['annot']

    async def refresh():
        log.append('refresh')

    async def logout():
        log.append('logout')

    return Actions(open_folder=lambda: log.append('open'),
                   set_mode=lambda m: (mode.__setitem__(0, m), log.append(f'mode {m}')),
                   get_mode=lambda: mode[0], refresh=refresh,
                   quit=lambda: log.append('quit'),
                   get_autostart=lambda: False, set_autostart=None, logout=logout)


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
    from rmfuse.desktop import Desktop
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
            assert props['Id'][1] == 'rmfuse'
            assert props['IconName'][1] == 'rmfuse-starting-symbolic'
            assert os.path.exists(os.path.join(props['IconThemePath'][1], 'rmfuse-ok-symbolic.svg'))

            xml = (await host.call('/StatusNotifierItem', 'org.freedesktop.DBus.Introspectable',
                                   'Introspect'))[0]
            assert 'org.kde.StatusNotifierItem' in xml

            # The status shows in the icon, tooltip and menu
            fresh_status.connected()
            with fresh_status.busy('Rendering Notes'):
                await trio.sleep(0.05)
                props = (await host.call('/StatusNotifierItem', 'org.freedesktop.DBus.Properties',
                                         'GetAll', 's', ('org.kde.StatusNotifierItem',)))[0]
                assert props['IconName'][1] == 'rmfuse-busy-symbolic'
                assert props['ToolTip'][1][3] == 'Rendering Notes'
            _, layout = await host.call('/MenuBar', 'com.canonical.dbusmenu', 'GetLayout',
                                        'iias', (0, -1, []))
            assert find(layout, 'Connected')
            original = find(layout, 'Original files')
            assert original[1]['toggle-state'][1] == 0

            # Menu clicks
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (original[0], 'clicked', ('s', ''), 0))
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (find(layout, 'Refresh from cloud')[0], 'clicked', ('s', ''), 0))
            await host.call('/StatusNotifierItem', 'org.kde.StatusNotifierItem',
                            'Activate', 'ii', (0, 0))
            _, layout = await host.call('/MenuBar', 'com.canonical.dbusmenu', 'GetLayout',
                                        'iias', (0, -1, []))
            assert find(layout, 'Original files')[1]['toggle-state'][1] == 1
            assert log == ['mode orig', 'refresh', 'open']
            await host.call('/MenuBar', 'com.canonical.dbusmenu', 'Event', 'isvu',
                            (find(layout, 'Log out…')[0], 'clicked', ('s', ''), 0))
            await trio.sleep(0.05)
            assert log[-1] == 'logout'

            # Errors are shown and notified
            fresh_status.error('Cannot reach the reMarkable Cloud')
            with trio.fail_after(5):
                await host.notified.wait()
            assert host.notifications == [['RMfuse problem', 'Cannot reach the reMarkable Cloud']]
            props = (await host.call('/StatusNotifierItem', 'org.freedesktop.DBus.Properties',
                                     'GetAll', 's', ('org.kde.StatusNotifierItem',)))[0]
            assert props['Status'][1] == 'NeedsAttention'

            # The same error isn't repeated
            fresh_status.error('Cannot reach the reMarkable Cloud')
            await trio.sleep(0.1)
            assert len(host.notifications) == 1
            nursery.cancel_scope.cancel()

    trio.run(main)


def test_no_session_bus(monkeypatch, fresh_status):
    from rmfuse.desktop import Desktop
    monkeypatch.setenv('DBUS_SESSION_BUS_ADDRESS', 'unix:path=/nonexistent/bus')

    async def main():
        async with trio.open_nursery() as nursery:
            await nursery.start(Desktop(make_actions([])).run)  # Must not raise
            nursery.cancel_scope.cancel()
    trio.run(main)

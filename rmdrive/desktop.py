# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Tray icon and desktop notifications, over D-Bus.

The tray icon follows the StatusNotifierItem specification (what libappindicator
uses), with its menu exported through com.canonical.dbusmenu.  It shows in
KDE Plasma, XFCE, Cinnamon, LXQt and others, and in GNOME with the
"AppIndicator and KStatusNotifierItem Support" extension.  Notifications use
org.freedesktop.Notifications.

Everything is done with jeepney in the filesystem's trio loop, so there is
nothing to compile and no GUI toolkit to install.
"""

import logging
import os
import time
from pathlib import Path

import trio
from jeepney import (DBusAddress, MatchRule, MessageType, new_error, new_method_call,
                     new_method_return, new_signal)
from jeepney.bus_messages import message_bus
from jeepney.io.trio import open_dbus_router

from .status import BUSY, ERROR, OK, STARTING, status

log = logging.getLogger(__name__)

ICON_DIR = Path(__file__).parent / 'icons'
ITEM_PATH = '/StatusNotifierItem'
MENU_PATH = '/MenuBar'
ITEM_IFACE = 'org.kde.StatusNotifierItem'
MENU_IFACE = 'com.canonical.dbusmenu'
PROPS_IFACE = 'org.freedesktop.DBus.Properties'
INTROSPECT_IFACE = 'org.freedesktop.DBus.Introspectable'
WATCHER = DBusAddress('/StatusNotifierWatcher', bus_name='org.kde.StatusNotifierWatcher',
                      interface='org.kde.StatusNotifierWatcher')
FILE_MANAGER = DBusAddress('/org/freedesktop/FileManager1',
                           bus_name='org.freedesktop.FileManager1',
                           interface='org.freedesktop.FileManager1')
# A window-activation token from the panel is only good for a moment
TOKEN_SECONDS = 10
NOTIFICATIONS = DBusAddress('/org/freedesktop/Notifications',
                            bus_name='org.freedesktop.Notifications',
                            interface='org.freedesktop.Notifications')

# Symbolic icons: drawn in one colour, which the panel replaces with its own
ICONS = {STARTING: 'rmdrive-starting-symbolic', OK: 'rmdrive-ok-symbolic',
         BUSY: 'rmdrive-busy-symbolic', ERROR: 'rmdrive-error-symbolic'}
# The ways of showing documents offered in the menu (the metadata mode is
# only reachable through the .mode file, for debugging)
MODES = [('annot', 'PDF with handwriting'), ('orig', 'Original files'),
         ('raw', 'reMarkable files (.zip)')]

# Coloured menu icons, sent as images: green when connected, blue while busy,
# red on errors, and blue for an available update.  Other menu icons come
# from the desktop's icon theme.
STATUS_ICONS = {OK: 'status-ok', BUSY: 'status-busy', ERROR: 'status-error',
                STARTING: 'status-busy'}
_icon_cache = {}


def ago(stamp):
    """'just now', '5 min ago', ... for a time.time() in the past."""
    minutes = int((time.time() - stamp) // 60)
    if minutes < 1:
        return 'just now'
    if minutes < 60:
        return f'{minutes} min ago'
    if minutes < 48 * 60:
        return f'{minutes // 60} h ago'
    return time.strftime('%d %b %Y', time.localtime(stamp))


def menu_icon(name):
    """PNG data of one of our coloured menu icons, or None."""
    if name not in _icon_cache:
        try:
            _icon_cache[name] = (ICON_DIR / 'menu' / f'{name}.png').read_bytes()
        except OSError:
            _icon_cache[name] = None
    return _icon_cache[name]

ITEM_XML = f'''<node>
 <interface name="{ITEM_IFACE}">
  <property name="Category" type="s" access="read"/>
  <property name="Id" type="s" access="read"/>
  <property name="Title" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
  <property name="IconName" type="s" access="read"/>
  <property name="IconThemePath" type="s" access="read"/>
  <property name="AttentionIconName" type="s" access="read"/>
  <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
  <property name="ItemIsMenu" type="b" access="read"/>
  <property name="Menu" type="o" access="read"/>
  <method name="Activate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="SecondaryActivate"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="ProvideXdgActivationToken"><arg type="s" direction="in"/></method>
  <method name="ContextMenu"><arg type="i" direction="in"/><arg type="i" direction="in"/></method>
  <method name="Scroll"><arg type="i" direction="in"/><arg type="s" direction="in"/></method>
  <signal name="NewIcon"/><signal name="NewToolTip"/><signal name="NewTitle"/>
  <signal name="NewStatus"><arg type="s"/></signal>
 </interface>
</node>'''

MENU_XML = f'''<node>
 <interface name="{MENU_IFACE}">
  <property name="Version" type="u" access="read"/>
  <property name="TextDirection" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
  <property name="IconThemePath" type="as" access="read"/>
  <method name="GetLayout"><arg type="i" direction="in"/><arg type="i" direction="in"/>
   <arg type="as" direction="in"/><arg type="u" direction="out"/>
   <arg type="(ia{{sv}}av)" direction="out"/></method>
  <method name="GetGroupProperties"><arg type="ai" direction="in"/>
   <arg type="as" direction="in"/><arg type="a(ia{{sv}})" direction="out"/></method>
  <method name="GetProperty"><arg type="i" direction="in"/><arg type="s" direction="in"/>
   <arg type="v" direction="out"/></method>
  <method name="Event"><arg type="i" direction="in"/><arg type="s" direction="in"/>
   <arg type="v" direction="in"/><arg type="u" direction="in"/></method>
  <method name="EventGroup"><arg type="a(isvu)" direction="in"/>
   <arg type="ai" direction="out"/></method>
  <method name="AboutToShow"><arg type="i" direction="in"/><arg type="b" direction="out"/></method>
  <method name="AboutToShowGroup"><arg type="ai" direction="in"/>
   <arg type="ai" direction="out"/><arg type="ai" direction="out"/></method>
  <signal name="LayoutUpdated"><arg type="u"/><arg type="i"/></signal>
  <signal name="ItemsPropertiesUpdated"><arg type="a(ia{{sv}})"/><arg type="a(ias)"/></signal>
 </interface>
</node>'''


class Actions:
    """What the tray menu can do; supplied by the filesystem."""

    def __init__(self, open_folder, set_mode, get_mode, refresh, quit,
                 get_autostart=None, set_autostart=None, logout=None,
                 get_update=None, install_update=None, check_updates=None, folder=None, get_backups=None, set_backups=None,
                 backup_folder=None, open_backup_folder=None, backup_status=None,
                 change_backup_folder=None, open_welcome=None, open_about=None):
        self.open_folder = open_folder     # called with an activation token or None
        self.folder = folder               # the mount point, to show via FileManager1
        self.set_mode = set_mode
        self.get_mode = get_mode
        self.refresh = refresh
        self.quit = quit
        self.get_autostart = get_autostart
        self.set_autostart = set_autostart
        self.logout = logout
        self.get_update = get_update          # None, or (commit, number of changes)
        self.install_update = install_update
        self.check_updates = check_updates    # async: look for an update now
        self.get_backups = get_backups     # automatic backups on?
        self.set_backups = set_backups
        self.backup_folder = backup_folder            # callable: where backups go
        self.open_backup_folder = open_backup_folder  # called with a token or None
        self.backup_status = backup_status  # () -> (progress text or None, last time or None)
        self.change_backup_folder = change_backup_folder
        self.open_welcome = open_welcome                  # async, called with a token or None
        self.open_about = open_about                      # called with a token or None


class Desktop:

    def __init__(self, actions, tray=True, notifications=True):
        self.actions = actions
        self.tray = tray
        self.notifications = notifications
        self.router = None
        self.bus_name = f'org.kde.StatusNotifierItem-{os.getpid()}-1'
        self._token = None
        self.revision = 1
        self._changed = trio.Event()
        self._notify_send, self._notify_recv = trio.open_memory_channel(32)
        self._registered = False
        self._tried = trio.Event()   # Set once registering with a tray has been tried

    async def tray_available(self):
        """Whether a tray host showed the icon (waits briefly for the attempt)."""
        if not self.tray:
            return False
        with trio.move_on_after(5):
            await self._tried.wait()
        return self._registered

    # Running ------------------------------------------------------------------

    async def run(self, task_status=trio.TASK_STATUS_IGNORED):
        try:
            async with open_dbus_router(bus='SESSION') as router:
                self.router = router
                async with trio.open_nursery() as nursery:
                    self._nursery = nursery
                    if self.notifications:
                        status.notifiers.append(self._queue_notification)
                        nursery.start_soon(self._send_notifications)
                    if self.tray:
                        await self._start_tray(nursery)
                    task_status.started()
                    await trio.sleep_forever()
        except (OSError, KeyError, ValueError) as error:
            # No session bus: running outside a desktop session
            log.info(f'No desktop integration ({error})')
            self._tried.set()
            task_status.started()
        finally:
            if self._queue_notification in status.notifiers:
                status.notifiers.remove(self._queue_notification)
            if self._on_status in status.listeners:
                status.listeners.remove(self._on_status)

    async def _start_tray(self, nursery):
        await self.router.send_and_get_reply(message_bus.RequestName(self.bus_name))
        nursery.start_soon(self._serve, self._filter(MatchRule(type='method_call'), 64))
        status.listeners.append(self._on_status)
        nursery.start_soon(self._emit_changes)
        nursery.start_soon(self._keep_registered)

    def _filter(self, rule, bufsize):
        # The filter is left in place until the connection closes: removing
        # filters while jeepney's router shuts down can make it fail.
        send, receive = trio.open_memory_channel(bufsize)
        self.router.filter(rule, channel=send)
        return receive

    async def _keep_registered(self):
        """Register with the tray host, now and whenever one (re)appears."""
        rule = MatchRule(type='signal', sender='org.freedesktop.DBus',
                         interface='org.freedesktop.DBus', member='NameOwnerChanged',
                         path='/org/freedesktop/DBus')
        rule.add_arg_condition(0, WATCHER.bus_name)
        await self.router.send_and_get_reply(message_bus.AddMatch(rule))
        owners = self._filter(rule, 4)
        await self._register()
        async for msg in owners:
            if msg.body[2]:  # A new owner
                await self._register()

    async def _register(self):
        reply = await self.router.send_and_get_reply(
            new_method_call(WATCHER, 'RegisterStatusNotifierItem', 's', (self.bus_name,)))
        self._tried.set()
        if reply.header.message_type == MessageType.error:
            if not self._registered:
                log.warning('No system tray found.  On GNOME, install the '
                            '"AppIndicator and KStatusNotifierItem Support" extension.')
        else:
            self._registered = True
            log.info('Tray icon registered')

    # Notifications ------------------------------------------------------------

    def _queue_notification(self, title, body, urgent, sound=None):
        try:
            self._notify_send.send_nowait((title, body, urgent, sound))
        except trio.WouldBlock:
            pass

    async def _send_notifications(self):
        async for title, body, urgent, sound in self._notify_recv:
            hints = {'urgency': ('y', 2 if urgent else 1),
                     'desktop-entry': ('s', 'rmdrive')}
            if sound:
                hints['sound-name'] = ('s', sound)
            else:
                hints['suppress-sound'] = ('b', True)
            msg = new_method_call(NOTIFICATIONS, 'Notify', 'susssasa{sv}i',
                                  ('rM Drive', 0, str(ICON_DIR / 'rmdrive.svg'), title, body,
                                   [], hints, -1))
            try:
                await self.router.send_and_get_reply(msg)
            except Exception as error:
                log.debug(f'Notification not shown: {error}')

    # Status changes -----------------------------------------------------------

    def _on_status(self):
        self._changed.set()

    async def _emit_changes(self):
        while True:
            await self._changed.wait()
            self._changed = trio.Event()
            self.revision += 1
            item = DBusAddress(ITEM_PATH, interface=ITEM_IFACE)
            menu = DBusAddress(MENU_PATH, interface=MENU_IFACE)
            for signal in (new_signal(item, 'NewIcon'), new_signal(item, 'NewToolTip'),
                           new_signal(item, 'NewStatus', 's', (self._item_status(),)),
                           new_signal(menu, 'LayoutUpdated', 'ui', (self.revision, 0))):
                await self.router.send(signal)
            await trio.sleep(0.2)  # Don't flood the tray host

    # Tray item ----------------------------------------------------------------

    def _item_status(self):
        return 'NeedsAttention' if status.summary[0] == ERROR else 'Active'

    def _item_props(self):
        state, text = status.summary
        icon = ICONS.get(state, ICONS[OK])
        return {
            'Category': ('s', 'ApplicationStatus'),
            'Id': ('s', 'rmdrive'),
            'Title': ('s', 'rM Drive'),
            'Status': ('s', self._item_status()),
            'IconName': ('s', icon),
            'AttentionIconName': ('s', ICONS[ERROR]),
            'IconThemePath': ('s', str(ICON_DIR)),
            'ToolTip': ('(sa(iiay)ss)', (icon, [], 'reMarkable Cloud',
                                         '\n'.join(status.activities) or text)),
            'ItemIsMenu': ('b', False),
            'Menu': ('o', MENU_PATH),
        }

    # Menu ---------------------------------------------------------------------

    def _status_line(self):
        state, text = status.summary
        if state == OK:
            synced = status.last_sync
            if synced is not None:
                text = f'Connected · synced {ago(synced)}'
        return state, text

    def _backup_line(self):
        if not self._backups():
            return 'Automatic backups are off'
        try:
            busy, last = self.actions.backup_status() if self.actions.backup_status else (None, None)
        except Exception:
            busy, last = None, None
        if busy:
            return busy
        return f'Last backup: {ago(last)}' if last else 'No backup yet'


    def _menu_items(self):
        """Return {id: (props, [child ids])}."""
        state, text = self._status_line()
        mode = self.actions.get_mode()
        update = self.actions.get_update() if self.actions.get_update else None

        def entry(label, icon=None, image=None, **extra):
            props = {'label': ('s', label)}
            data = menu_icon(image) if image else None
            if data:
                props['icon-data'] = ('ay', data)
            elif icon:
                props['icon-name'] = ('s', icon)
            props.update(extra)
            return props

        separator = {'type': ('s', 'separator')}
        # Everything under way, one line each: the first is in the status line
        MAX_ACTIVITY_LINES = 4
        more = status.activities[1:] if state == BUSY else status.activities
        activity_lines = more[:MAX_ACTIVITY_LINES]
        if len(more) > MAX_ACTIVITY_LINES:
            activity_lines[-1] = f'and {len(more) - MAX_ACTIVITY_LINES + 1} more'
        top = [1] + [60 + i for i in range(len(activity_lines))] + [2, 3, 5]
        if update and self.actions.install_update:
            top.append(20)
        elif self.actions.check_updates:
            top.append(21)
        top.append(6)
        backups = []
        if self.actions.set_backups or self.actions.backup_folder:
            top.append(13)
            backups = [50, 51]
            if self.actions.set_backups:
                backups.append(11)
            if self.actions.backup_folder:
                backups.append(12)
            if self.actions.change_backup_folder:
                backups.append(52)
        top.append(30)
        if self.actions.open_welcome:
            top.append(14)
        if self.actions.open_about:
            top.append(16)
        top += [8, 9]
        settings = [31] + [40 + i for i in range(len(MODES))] + [32, 7]
        if self.actions.logout:
            settings.append(10)

        changes = ''
        if update and update[1]:
            changes = f' ({update[1]} improvement{"s" if update[1] != 1 else ""})'
        items = {
            0: ({'children-display': ('s', 'submenu')}, top),
            1: (entry(text, image=STATUS_ICONS.get(state), enabled=('b', False)), []),
            2: (separator, []),
            3: (entry('Open reMarkable folder', 'folder-open-symbolic'), []),
            5: (entry('Sync now', 'view-refresh-symbolic'), []),
            21: (entry('Check for updates', 'software-update-available-symbolic', image='check-update'), []),
            20: (entry(f'Install update{changes}', 'software-update-available-symbolic',
                       image='update'), []),
            6: (separator, []),
            30: (entry('Settings', 'emblem-system-symbolic',
                       **{'children-display': ('s', 'submenu')}), settings),
            31: (entry('Show documents as', enabled=('b', False)), []),
            32: (separator, []),
            7: (entry('Start at login', 'system-shutdown-symbolic', **{
                'toggle-type': ('s', 'checkmark'),
                'toggle-state': ('i', 1 if self._autostart() else 0),
                'enabled': ('b', self.actions.set_autostart is not None)}), []),
            13: (entry('Backups', 'document-save-symbolic',
                       **{'children-display': ('s', 'submenu')}), backups),
            50: (entry(self._backup_line(), enabled=('b', False)), []),
            51: (separator, []),
            11: (entry('Automatic backups', **{
                'toggle-type': ('s', 'checkmark'),
                'toggle-state': ('i', 1 if self._backups() else 0)}), []),
            12: (entry('Open backup folder', 'folder-open-symbolic'), []),
            52: (entry('Change folder…', 'document-edit-symbolic'), []),
            10: (entry('Log out…', 'system-log-out-symbolic'), []),
            # Our own open book: icon themes draw "help" icons very differently
            14: (entry('Welcome & setup', 'help-browser-symbolic', image='welcome'), []),
            16: (entry('About rM Drive', 'help-about-symbolic'), []),
            8: (separator, []),
            9: (entry('Quit and unmount', 'media-eject-symbolic'), []),
        }
        for i, line in enumerate(activity_lines):
            items[60 + i] = (entry(line, image=STATUS_ICONS[BUSY], enabled=('b', False)), [])
        for i, (name, label) in enumerate(MODES):
            items[40 + i] = ({'label': ('s', label), 'toggle-type': ('s', 'radio'),
                              'toggle-state': ('i', 1 if name == mode else 0)}, [])
        return items

    def _backups(self):
        try:
            return bool(self.actions.get_backups and self.actions.get_backups())
        except Exception:
            return False

    def _autostart(self):
        try:
            return bool(self.actions.get_autostart and self.actions.get_autostart())
        except Exception:
            return False

    def _layout(self, items, item_id, depth):
        props, children = items[item_id]
        kids = []
        if depth != 0:
            kids = [('(ia{sv}av)', self._layout(items, c, depth - 1)) for c in children]
        return (item_id, props, kids)

    def _take_token(self):
        """The panel's activation token, if it sent a fresh one (single use)."""
        token, self._token = self._token, None
        if token and time.monotonic() - token[1] < TOKEN_SECONDS:
            return token[0]
        return None

    async def _open_folder(self, folder=None, fallback=None):
        """Open the mount point (or `folder`, with `fallback(token)` if the
        file manager can't be asked) in the file manager, in front of other
        windows.

        Wayland compositors only raise a new window when it brings an
        activation token.  Panels that support it hand us one when the icon
        is clicked; it is passed on.  Asking the running file manager over
        D-Bus (FileManager1) also lets it present its window itself.
        """
        token = self._take_token()
        if folder is None:
            folder, fallback = self.actions.folder, self.actions.open_folder
        if folder and self.router is not None:
            uri = Path(folder).absolute().as_uri()
            try:
                with trio.fail_after(5):
                    reply = await self.router.send_and_get_reply(new_method_call(
                        FILE_MANAGER, 'ShowFolders', 'ass', ([uri], token or '')))
                if reply.header.message_type == MessageType.method_return:
                    return
                log.debug(f'FileManager1 refused: {reply.body}')
            except Exception as error:
                log.debug(f'FileManager1 not available: {error!r}')
        fallback(token)

    async def _menu_event(self, item_id, event):
        if event != 'clicked':
            return
        actions = self.actions
        if item_id == 3:
            await self._open_folder()
        elif item_id == 16 and actions.open_about:
            actions.open_about(self._take_token())
            return
        elif item_id == 14 and actions.open_welcome:
            self._nursery.start_soon(actions.open_welcome, self._take_token())
            return
        elif item_id == 52 and self.actions.change_backup_folder:
            self._nursery.start_soon(self.actions.change_backup_folder)
            return
        elif item_id == 12 and self.actions.backup_folder:
            folder = Path(self.actions.backup_folder())
            try:
                folder.mkdir(parents=True, exist_ok=True)
            except OSError as error:
                status.notify('rM Drive', f'Could not open the backup folder: {error}')
                return
            await self._open_folder(str(folder), self.actions.open_backup_folder)
        elif 40 <= item_id < 40 + len(MODES):
            actions.set_mode(MODES[item_id - 40][0])
        elif item_id == 5:
            await actions.refresh()
        elif item_id == 7 and actions.set_autostart:
            enable = not self._autostart()
            try:
                await trio.to_thread.run_sync(actions.set_autostart, enable)
                status.notify('rM Drive', 'Will start at login' if enable
                              else 'Will no longer start at login')
            except Exception as error:
                status.notify('rM Drive', f'Could not change autostart: {error}', urgent=True)
        elif item_id == 9:
            actions.quit()
            return
        elif item_id == 10 and actions.logout:
            # This asks for confirmation; don't hold up the menu meanwhile
            self._nursery.start_soon(actions.logout)
            return
        elif item_id == 11 and actions.set_backups:
            try:
                actions.set_backups(not self._backups())
            except Exception as error:
                status.notify('rM Drive', f'Could not change backups: {error}', urgent=True)
        elif item_id == 21 and actions.check_updates:
            self._nursery.start_soon(actions.check_updates)
            return
        elif item_id == 20 and actions.install_update:
            self._nursery.start_soon(actions.install_update)
            return
        self._on_status()

    # Serving D-Bus calls ------------------------------------------------------

    async def _serve(self, calls):
        async for msg in calls:
            try:
                reply = await self._handle(msg)
            except Exception as error:
                log.exception('Error handling D-Bus call')
                reply = new_error(msg, 'org.freedesktop.DBus.Error.Failed', 's', (str(error),))
            if reply is not None:
                await self.router.send(reply)

    async def _handle(self, msg):
        fields = msg.header.fields
        path = fields.get(1)       # HeaderFields.path
        iface = fields.get(2)      # HeaderFields.interface
        member = fields.get(3)     # HeaderFields.member
        body = msg.body

        if iface == INTROSPECT_IFACE and member == 'Introspect':
            xml = {ITEM_PATH: ITEM_XML, MENU_PATH: MENU_XML}.get(
                path, '<node><node name="StatusNotifierItem"/><node name="MenuBar"/></node>')
            return new_method_return(msg, 's', (xml,))

        if iface == PROPS_IFACE:
            props = (self._item_props() if path == ITEM_PATH else
                     self._menu_props() if path == MENU_PATH else {})
            if member == 'GetAll':
                return new_method_return(msg, 'a{sv}', (props,))
            if member == 'Get':
                if body[1] in props:
                    return new_method_return(msg, 'v', (props[body[1]],))
                return new_error(msg, 'org.freedesktop.DBus.Error.UnknownProperty')
            return new_error(msg, 'org.freedesktop.DBus.Error.PropertyReadOnly')

        if path == ITEM_PATH:
            if member == 'ProvideXdgActivationToken' and body:
                self._token = (body[0], time.monotonic())
            elif member == 'Activate':
                self._nursery.start_soon(self._open_folder)
            return new_method_return(msg)

        if path == MENU_PATH:
            items = self._menu_items()
            if member == 'GetLayout':
                parent, depth = body[0], body[1]
                if parent not in items:
                    parent = 0
                return new_method_return(msg, 'u(ia{sv}av)',
                                         (self.revision, self._layout(items, parent, depth)))
            if member == 'GetGroupProperties':
                ids = body[0] or list(items)
                return new_method_return(msg, 'a(ia{sv})',
                                         ([(i, items[i][0]) for i in ids if i in items],))
            if member == 'GetProperty':
                props = items.get(body[0], ({}, []))[0]
                if body[1] in props:
                    return new_method_return(msg, 'v', (props[body[1]],))
                return new_error(msg, 'org.freedesktop.DBus.Error.InvalidArgs')
            if member == 'Event':
                await self._menu_event(body[0], body[1])
                return new_method_return(msg)
            if member == 'EventGroup':
                for item_id, event, _, _ in body[0]:
                    await self._menu_event(item_id, event)
                return new_method_return(msg, 'ai', ([],))
            if member == 'AboutToShow':
                return new_method_return(msg, 'b', (False,))
            if member == 'AboutToShowGroup':
                return new_method_return(msg, 'aiai', ([], []))

        if msg.header.flags & 1:  # NO_REPLY_EXPECTED
            return None
        return new_error(msg, 'org.freedesktop.DBus.Error.UnknownMethod', 's',
                         (f'Unknown method {iface}.{member} on {path}',))

    def _menu_props(self):
        return {'Version': ('u', 3), 'TextDirection': ('s', 'ltr'),
                'Status': ('s', 'normal'), 'IconThemePath': ('as', [str(ICON_DIR)])}

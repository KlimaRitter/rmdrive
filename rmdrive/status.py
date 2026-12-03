# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""What rM Drive is doing, for the tray icon and desktop notifications.

The filesystem reports activity and events here; listeners (the tray icon,
the notifier) are told about changes.  Everything runs in one trio loop, so
listeners are plain callables that must not block.
"""

import contextlib
import contextvars
import logging
import time

log = logging.getLogger(__name__)

STARTING = 'starting'
OK = 'ok'
BUSY = 'busy'
ERROR = 'error'

# Don't repeat the same error notification more often than this
ERROR_REPEAT_SECONDS = 300


# The busy task the running code belongs to, so deeper code can report
# progress on it
current_task = contextvars.ContextVar('current_task', default=None)


class Task:
    """Work under way; its description can change as it progresses."""

    def __init__(self, owner, key):
        self._owner = owner
        self._key = key

    def set(self, description):
        tasks = self._owner.tasks
        if self._key in tasks and tasks[self._key] != description:
            tasks[self._key] = description
            self._owner._changed()

    def set_from_thread(self, description):
        """Like set(), from a worker thread started with trio.to_thread."""
        import trio
        try:
            trio.lowlevel.current_task()
        except RuntimeError:
            pass
        else:
            return self.set(description)  # Already in the trio loop
        try:
            trio.from_thread.run_sync(self.set, description)
        except Exception:
            pass


class Status:

    def __init__(self):
        self.state = STARTING
        self.message = 'Connecting to the reMarkable Cloud'
        self.tasks = {}     # id -> description of work under way
        self._next_task = 0
        self.mode = None
        self.last_sync = None   # time.time() of the last successful check
        self.update = None      # (commit, number of changes) when one is available
        self.listeners = []
        self.notifiers = []
        self._last_errors = {}

    # Reporting ----------------------------------------------------------------

    def connected(self):
        if self.state in (STARTING, ERROR):
            self.state = OK
            self.message = 'Connected'
            self._changed()

    def synced(self):
        """The file list was just checked against the cloud."""
        self.last_sync = time.time()
        self.connected()
        self._changed()

    def set_update(self, update):
        if update != self.update:
            self.update = update
            self._changed()

    def error(self, message, notify=True):
        """Something went wrong talking to the cloud."""
        self.state = ERROR
        self.message = message
        self._changed()
        if notify:
            self.notify('rM Drive problem', message, urgent=True, key=message)

    @contextlib.contextmanager
    def busy(self, description):
        """Mark work under way, e.g. `with status.busy('Rendering x') as task:`.
        `task.set(...)` updates the description."""
        key = self._next_task
        self._next_task += 1
        self.tasks[key] = description
        task = Task(self, key)
        token = current_task.set(task)
        self._changed()
        try:
            yield task
        finally:
            current_task.reset(token)
            del self.tasks[key]
            self._changed()

    def set_mode(self, mode):
        self.mode = mode
        self._changed()

    def notify(self, title, body='', urgent=False, key=None, sound=None):
        """Show a desktop notification.  With a `key`, identical
        notifications are not repeated for a while.  `sound` names a sound
        from the desktop's sound theme; urgent ones get a warning sound."""
        if key is not None:
            last = self._last_errors.get(key)
            if last is not None and time.monotonic() - last < ERROR_REPEAT_SECONDS:
                return
            self._last_errors[key] = time.monotonic()
        log.info(f'{title}: {body}')
        if sound is None and urgent:
            sound = 'dialog-warning'
        for notifier in list(self.notifiers):
            try:
                notifier(title, body, urgent, sound)
            except Exception:
                log.exception('Notification failed')

    # Describing ---------------------------------------------------------------

    @property
    def summary(self):
        """(state, one-line description) as shown in the tray."""
        if self.state == ERROR:
            return ERROR, self.message
        if self.tasks:
            return BUSY, next(iter(self.tasks.values()))
        return self.state, self.message

    @property
    def activities(self):
        """Descriptions of all work under way, oldest first."""
        return list(self.tasks.values())

    def _changed(self):
        for listener in list(self.listeners):
            try:
                listener()
            except Exception:
                log.exception('Status listener failed')


status = Status()

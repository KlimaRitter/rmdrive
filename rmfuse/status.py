# This file is part of RMfuse and is distributed under the MIT license.

"""What RMfuse is doing, for the tray icon and desktop notifications.

The filesystem reports activity and events here; listeners (the tray icon,
the notifier) are told about changes.  Everything runs in one trio loop, so
listeners are plain callables that must not block.
"""

import contextlib
import logging
import time

log = logging.getLogger(__name__)

STARTING = 'starting'
OK = 'ok'
BUSY = 'busy'
ERROR = 'error'

# Don't repeat the same error notification more often than this
ERROR_REPEAT_SECONDS = 300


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
            self.notify('RMfuse problem', message, urgent=True, key=message)

    @contextlib.contextmanager
    def busy(self, description):
        """Mark work under way, e.g. `with status.busy('Rendering x'):`"""
        task = self._next_task
        self._next_task += 1
        self.tasks[task] = description
        self._changed()
        try:
            yield
        finally:
            del self.tasks[task]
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
            return BUSY, next(iter(self.tasks.values())) + (
                f' (+{len(self.tasks) - 1} more)' if len(self.tasks) > 1 else '')
        return self.state, self.message

    def _changed(self):
        for listener in list(self.listeners):
            try:
                listener()
            except Exception:
                log.exception('Status listener failed')


status = Status()

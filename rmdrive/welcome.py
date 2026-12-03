# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""The welcome and setup page, shown in the browser.

rM Drive serves one small page on 127.0.0.1, at a random port, and opens it
in the browser.  It explains what rM Drive does, with screenshots, and lets
the user change the main settings, which apply at once.

Only this computer can reach the page.  Its address holds a random key,
required for every change, and requests must name 127.0.0.1 as their host,
so other web pages can't use it.  The server stops after half an hour
without requests and starts again, with a new key, when needed.
"""

import json
import logging
import secrets
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import trio

from .preferences import MODES, REFRESH_CHOICES

log = logging.getLogger(__name__)

PAGE_DIR = Path(__file__).parent / 'welcome_page'
IDLE_SECONDS = 30 * 60
MAX_HEADER = 16 * 1024
MAX_BODY = 64 * 1024
TYPES = {'.png': 'image/png', '.svg': 'image/svg+xml', '.jpg': 'image/jpeg', '.woff2': 'font/woff2'}
SECURITY_HEADERS = {
    'Cache-Control': 'no-store',
    'Referrer-Policy': 'no-referrer',
    'X-Content-Type-Options': 'nosniff',
    'X-Frame-Options': 'DENY',
    'Content-Security-Policy': ("default-src 'none'; img-src 'self'; font-src 'self'; style-src 'unsafe-inline'; "
                                "script-src 'unsafe-inline'; connect-src 'self'; "
                                "base-uri 'none'; form-action 'none'; frame-ancestors 'none'"),
}


class BadRequest(Exception):
    def __init__(self, code, message):
        super().__init__(message)
        self.code = code


class WelcomeServer:

    def __init__(self, preferences, open_folder=None):
        """`preferences` is a Preferences; `open_folder()` opens the
        reMarkable folder."""
        self.preferences = preferences
        self.open_folder = open_folder
        self.port = None
        self.key = None
        self._last_request = 0

    @property
    def url(self):
        if self.port is None:
            return None
        return f'http://127.0.0.1:{self.port}/?key={self.key}'

    async def start(self, nursery):
        """Start serving, if not already, and return the page's address."""
        if self.port is None:
            await nursery.start(self._run)
        return self.url

    async def _run(self, task_status=trio.TASK_STATUS_IGNORED):
        listeners = await trio.open_tcp_listeners(0, host='127.0.0.1')
        self.port = listeners[0].socket.getsockname()[1]
        self.key = secrets.token_urlsafe(24)
        self._last_request = trio.current_time()
        try:
            async with trio.open_nursery() as nursery:
                await nursery.start(trio.serve_listeners, self._serve, listeners)
                task_status.started()
                while trio.current_time() - self._last_request < IDLE_SECONDS:
                    await trio.sleep(60)
                nursery.cancel_scope.cancel()
        finally:
            self.port = None
            self.key = None

    # HTTP ---------------------------------------------------------------------

    async def _serve(self, stream):
        try:
            with trio.move_on_after(30):
                try:
                    method, target, headers, body = await self._read_request(stream)
                    self._last_request = trio.current_time()
                    code, content_type, data = await self._route(method, target, headers, body)
                except BadRequest as error:
                    code, content_type = error.code, 'application/json'
                    data = json.dumps({'error': str(error)}).encode()
                await self._respond(stream, code, content_type, data)
        except (trio.BrokenResourceError, trio.ClosedResourceError):
            pass
        except Exception:
            log.exception('Error in the welcome page')
        finally:
            await stream.aclose()

    @staticmethod
    async def _read_request(stream):
        data = b''
        while b'\r\n\r\n' not in data:
            if len(data) > MAX_HEADER:
                raise BadRequest(431, 'Request too large')
            chunk = await stream.receive_some(4096)
            if not chunk:
                raise trio.BrokenResourceError
            data += chunk
        head, _, body = data.partition(b'\r\n\r\n')
        lines = head.decode('latin-1').split('\r\n')
        try:
            method, target, _ = lines[0].split(' ', 2)
        except ValueError:
            raise BadRequest(400, 'Bad request')
        headers = {}
        for line in lines[1:]:
            name, _, value = line.partition(':')
            headers[name.strip().lower()] = value.strip()
        length = int(headers.get('content-length') or 0)
        if length > MAX_BODY:
            raise BadRequest(413, 'Request too large')
        while len(body) < length:
            chunk = await stream.receive_some(4096)
            if not chunk:
                raise trio.BrokenResourceError
            body += chunk
        return method, target, headers, body[:length]

    @staticmethod
    async def _respond(stream, code, content_type, data):
        reasons = {200: 'OK', 400: 'Bad Request', 403: 'Forbidden', 404: 'Not Found',
                   405: 'Method Not Allowed', 413: 'Payload Too Large',
                   431: 'Request Header Fields Too Large', 500: 'Internal Server Error'}
        headers = {'Content-Type': content_type, 'Content-Length': str(len(data)),
                   'Connection': 'close', **SECURITY_HEADERS}
        head = f'HTTP/1.1 {code} {reasons.get(code, "Error")}\r\n' + ''.join(
            f'{k}: {v}\r\n' for k, v in headers.items()) + '\r\n'
        await stream.send_all(head.encode('latin-1') + data)

    async def _route(self, method, target, headers, body):
        # Requests must be addressed to us by number, which stops other web
        # pages from reaching us through a name of their own (DNS rebinding)
        if headers.get('host') not in (f'127.0.0.1:{self.port}', f'localhost:{self.port}'):
            raise BadRequest(403, 'Wrong host')
        url = urlsplit(target)
        path = url.path

        if path.startswith('/assets/') and method == 'GET':
            name = path[len('/assets/'):]
            file = PAGE_DIR / name
            if '/' in name or name.startswith('.') or file.suffix not in TYPES \
                    or not file.is_file():
                raise BadRequest(404, 'Not found')
            return 200, TYPES[file.suffix], file.read_bytes()

        if path == '/' and method == 'GET':
            key = parse_qs(url.query).get('key', [''])[0]
            if not secrets.compare_digest(key, self.key or ''):
                return 403, 'text/plain; charset=utf-8', (
                    b'This page has expired. Open it again from the rM Drive menu.')
            return 200, 'text/html; charset=utf-8', self._page()

        if path.startswith('/api/'):
            if not secrets.compare_digest(headers.get('x-rmdrive-key', ''), self.key or ''):
                raise BadRequest(403, 'This page has expired; open it again from the rM Drive menu')
            if method != 'POST':
                raise BadRequest(405, 'Use POST')
            if headers.get('content-type', '').split(';')[0] != 'application/json':
                raise BadRequest(400, 'Send JSON')
            try:
                request = json.loads(body or b'{}')
            except ValueError:
                raise BadRequest(400, 'Bad JSON')
            result = await self._api(path[len('/api/'):], request)
            return 200, 'application/json', json.dumps(result).encode()

        raise BadRequest(404, 'Not found')

    async def _api(self, name, request):
        if name == 'settings':
            return self.preferences.current()
        if name == 'save':
            try:
                return await self.preferences.apply(request)
            except (ValueError, OSError, RuntimeError) as error:
                raise BadRequest(400, str(error))
        if name == 'choose-folder':
            from .cloud.api import choose_folder
            folder = await trio.to_thread.run_sync(
                choose_folder, 'Where should backups go?',
                self.preferences.current()['backup_folder'])
            return {'folder': folder}
        if name == 'open-folder' and self.open_folder:
            self.open_folder()
            return {}
        raise BadRequest(404, 'Not found')

    def _page(self):
        page = (PAGE_DIR / 'index.html').read_text(encoding='utf-8')
        data = {
            'key': self.key,
            'settings': self.preferences.current(),
            'modes': [{'value': v, 'label': l, 'text': t} for v, l, t in MODES],
            'refresh': [{'value': v, 'label': l} for v, l in REFRESH_CHOICES],
        }
        # </ can't end the script early once escaped
        blob = json.dumps(data).replace('</', '<\\/')
        return page.replace('/*RMDRIVE_DATA*/null', blob).encode('utf-8')

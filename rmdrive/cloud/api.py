# Original code: Copyright 2019 Stijn Van Campenhout (rmapy) and
# Copyright 2020-2021 Robert Schroll (rmcl/RMfuse), MIT license
# (see LICENSES/MIT-rmapy.txt and LICENSES/MIT-RMfuse.txt).
# Changes: Copyright 2025-2026 the rM Drive contributors.
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Low-level access to the reMarkable Cloud.

This speaks the "sync v3" protocol that the reMarkable apps and tablets have
used since 2023, which replaced the `document-storage/json/2` API.  All data
are stored as blobs, addressed by their SHA-256 hash.  A single "root" record
names the hash of the root index, along with a generation number that is used
to detect concurrent modifications.
"""

import base64
import json
import logging
import os
import shutil
import subprocess
import sys
import textwrap
import uuid
from pathlib import Path

import httpx
import trio

from . import cache
from .config import Config
from .const import (AUTH_HOST, DEVICE_DESC, DEVICE_REGISTER_URL, DEVICE_TOKEN_URL,
                    MAX_CACHED_BLOB, MAX_CONCURRENT_REQUESTS, SYNC_HOST,
                    USER_AGENT, USER_TOKEN_URL, USER_TOKEN_VALIDITY)
from .exceptions import ApiError, AuthError, ConflictError
from .utils import now

try:
    import crc32c as _crc32c

    def crc32c(data):
        return _crc32c.crc32c(data)

except ImportError:  # pragma: no cover - exercised only without the C extension
    _CRC_TABLE = []
    for _i in range(256):
        _c = _i
        for _ in range(8):
            _c = (_c >> 1) ^ 0x82F63B78 if _c & 1 else _c >> 1
        _CRC_TABLE.append(_c)

    def crc32c(data):
        crc = 0xFFFFFFFF
        table = _CRC_TABLE
        for byte in data:
            crc = table[(crc ^ byte) & 0xFF] ^ (crc >> 8)
        return crc ^ 0xFFFFFFFF

log = logging.getLogger(__name__)

# Candidate names for the root index blob, most likely first
ROOT_INDEX_NAMES = ('root.docSchema', 'roothash')


def _jwt_expiry(token):
    """Return the expiry time (as a timestamp) of a JWT, or None."""
    try:
        payload = token.split('.')[1]
        payload += '=' * (-len(payload) % 4)
        return float(json.loads(base64.urlsafe_b64decode(payload))['exp'])
    except (IndexError, KeyError, TypeError, ValueError):
        return None


class Client:
    """API client for the reMarkable Cloud."""

    def __init__(self, config=None, transport=None, sync_host=SYNC_HOST):
        self.config = config if config is not None else Config()
        self.sync_host = sync_host.rstrip('/')
        self._transport = transport  # For testing
        self._http = None
        self._http_token = None
        self._limiter = None
        self._limiter_token = None
        # Name of the root index blob, as the server knows it
        self.root_filename = ROOT_INDEX_NAMES[0]

    # HTTP plumbing ----------------------------------------------------------

    def _current_token(self):
        try:
            return trio.lowlevel.current_trio_token()
        except RuntimeError:
            return None

    def http(self):
        # Command-line tasks (login, backups) each run their own trio event
        # loop.  Network connections cannot be shared between loops, so we
        # keep one HTTP client per loop.
        token = self._current_token()
        if self._http is None or self._http_token is not token:
            kw = {'transport': self._transport} if self._transport else {}
            self._http = httpx.AsyncClient(timeout=httpx.Timeout(60.0, connect=20.0),
                                           follow_redirects=True, **kw)
            self._http_token = token
        return self._http

    def limiter(self):
        token = self._current_token()
        if self._limiter is None or self._limiter_token is not token:
            self._limiter = trio.CapacityLimiter(MAX_CONCURRENT_REQUESTS)
            self._limiter_token = token
        return self._limiter

    async def request(self, method, url, *, content=None, json_body=None,
                      headers=None, auth=True, allow_renew=True, retries=3):
        if not url.startswith('http'):
            url = self.sync_host + '/' + url.lstrip('/')
        _headers = {'user-agent': USER_AGENT}
        if auth:
            if not self._user_token_valid():
                await self.renew_token()
            _headers['authorization'] = f'Bearer {self.config["usertoken"]}'
        if headers:
            _headers.update(headers)

        async with self.limiter():
            try:
                resp = await self.http().request(method, url, content=content,
                                                 json=json_body, headers=_headers)
            except httpx.HTTPError as error:
                raise ApiError(f'{method} {url} failed: {error}')

        if resp.status_code == 429 and retries > 0:
            try:
                delay = min(float(resp.headers.get('retry-after', 2)), 30)
            except ValueError:
                delay = 2
            log.info(f'Rate limited by the cloud; waiting {delay:g}s')
            await trio.sleep(delay)
            return await self.request(method, url, content=content, json_body=json_body,
                                      headers=headers, auth=auth, allow_renew=allow_renew,
                                      retries=retries - 1)

        if auth and allow_renew and resp.status_code == 401:
            log.debug('Got 401 code; trying to renew token')
            await self.renew_token()
            return await self.request(method, url, content=content, json_body=json_body,
                                      headers=headers, auth=auth, allow_renew=False)
        return resp

    @staticmethod
    def check_response(resp, what):
        if resp.status_code >= 400:
            log.error(f'{what} failed with status {resp.status_code}: {resp.text[:200]}')
            raise ApiError(f'{what} failed with status {resp.status_code}', response=resp)
        return resp

    # Authentication ---------------------------------------------------------

    def _user_token_valid(self):
        token = self.config.get('usertoken')
        if not token:
            return False
        expiry = _jwt_expiry(token)
        if expiry is None:
            expiry = self.config.get('usertoken-timestamp', 0) + USER_TOKEN_VALIDITY
        # Renew a minute early, to avoid racing the expiry
        return now().timestamp() < expiry - 60

    async def register_device(self, code):
        """Register this client with a one-time code from DEVICE_REGISTER_URL."""
        body = {
            'code': code.strip(),
            'deviceDesc': DEVICE_DESC,
            'deviceID': str(uuid.uuid4()),
        }
        resp = await self.request('POST', DEVICE_TOKEN_URL, json_body=body, auth=False)
        if resp.status_code != 200 or not resp.text.strip():
            raise AuthError(f'Could not register device (status code {resp.status_code})')
        self.config['devicetoken'] = resp.text.strip()
        await self.renew_token()
        return True

    async def prompt_register_device(self):
        if self.config.get('devicetoken'):
            try:
                await self.renew_token()
                return
            except AuthError as error:
                log.error(f'{error}; a new one-time code is needed')
                del self.config['devicetoken']

        if sys.stdin.isatty() and sys.stdout.isatty():
            ask = self._ask_code_terminal
        elif graphical_prompt_available():
            ask = self._ask_code_graphical
        else:
            raise AuthError('Device is not registered, and there is no terminal or '
                            'desktop to ask for a one-time code.  Run rmdrive once in a '
                            'terminal to register.')

        problem = None
        for _ in range(3):
            code = await ask(problem)
            if not code:
                raise AuthError('No one-time code given')
            try:
                return await self.register_device(code)
            except AuthError as error:
                problem = f'That code did not work ({error}).  Codes can only be used once; please get a new one.'
                log.error(problem)
        raise AuthError('Could not register with the reMarkable Cloud')

    async def _ask_code_terminal(self, problem=None):
        if problem:
            print(f'\n{problem}')
        else:
            print(textwrap.dedent(f"""
                rM Drive needs to be registered with the reMarkable Cloud.  To do
                this, please visit
                    {DEVICE_REGISTER_URL}
                to get a one-time code.

                (You may be prompted to log into your reMarkable account.  If
                this happens, you may not be redirected to the one-time code page.
                In this case, you may open the above link a second time to get the
                code.)
            """).strip())
        return await trio.to_thread.run_sync(input, '\nEnter the one-time code: ')

    async def _ask_code_graphical(self, problem=None):
        if problem is None:
            # Open the page where the code is shown
            try:
                subprocess.Popen(['xdg-open', DEVICE_REGISTER_URL],
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                 start_new_session=True)
            except OSError:
                pass
        text = ((problem + '\n\n') if problem else '') + (
            'rM Drive needs to be connected to your reMarkable account.\n\n'
            f'Your browser should now show {DEVICE_REGISTER_URL}\n'
            '(log in if asked, then open the page again).\n\n'
            'Enter the one-time code shown there:')
        return await trio.to_thread.run_sync(ask_graphically, text)

    async def renew_token(self):
        log.debug('Renewing user token')
        device_token = self.config.get('devicetoken')
        if not device_token:
            raise AuthError('Please register a device first')
        resp = await self.request('POST', USER_TOKEN_URL, auth=False,
                                  headers={'authorization': f'Bearer {device_token}'})
        if resp.status_code >= 400 or not resp.text.strip():
            detail = resp.text.strip()[:200]
            raise AuthError(f'Cannot renew user token from {AUTH_HOST} '
                            f'(status code {resp.status_code})'
                            + (f': {detail}' if detail else ''))
        self.config.update({
            'usertoken': resp.text.strip(),
            'usertoken-timestamp': now().timestamp(),
        })
        return True

    # Sync protocol ----------------------------------------------------------

    async def get_root(self):
        """Return (hash, generation, schema version) of the root index."""
        resp = await self.request('GET', '/sync/v4/root')
        if resp.status_code == 404:
            resp = await self.request('GET', '/sync/v3/root')
        self.check_response(resp, 'Getting root')
        try:
            data = resp.json()
            return data['hash'], data['generation'], data.get('schemaVersion')
        except (ValueError, KeyError):
            raise ApiError('Unexpected response for root', response=resp)

    async def put_root(self, hash_, generation):
        """Point the root to a new index.  Raises ConflictError if the root
        has been changed since `generation`."""
        body = {'broadcast': True, 'generation': generation, 'hash': hash_}
        resp = await self.request('PUT', '/sync/v3/root', json_body=body)
        if resp.status_code in (409, 412):
            raise ConflictError('Root was modified by another client', response=resp)
        self.check_response(resp, 'Updating root')
        try:
            return resp.json()['generation']
        except (ValueError, KeyError):
            return None

    async def get_blob(self, hash_, filename, cacheable=False):
        """Download a blob.  The server checks the `rm-filename` header against
        the name the blob was uploaded under.  `filename` may be a list of
        names to try, for blobs whose name is not certain."""
        if cacheable:
            data = cache.get_blob(hash_)
            if data is not None:
                return data
        names = [filename] if isinstance(filename, str) else list(filename)
        for i, name in enumerate(names):
            resp = await self.request('GET', f'/sync/v3/files/{hash_}',
                                      headers={'rm-filename': name})
            if resp.status_code == 400 and 'rm-filename' in resp.text and i + 1 < len(names):
                log.debug(f'Server rejected rm-filename {name!r}; trying {names[i + 1]!r}')
                continue
            self.check_response(resp, f'Downloading {name}')
            if len(names) > 1:
                log.info(f'Root index is named {name!r}')
                self.root_filename = name
            break
        data = resp.content
        if cacheable and len(data) <= MAX_CACHED_BLOB:
            cache.set_blob(hash_, data)
        return data

    async def put_blob(self, hash_, data, filename):
        crc = base64.b64encode(crc32c(data).to_bytes(4, 'big')).decode('ascii')
        headers = {
            'content-type': 'application/octet-stream',
            'rm-filename': filename,
            'x-goog-hash': f'crc32c={crc}',
        }
        resp = await self.request('PUT', f'/sync/v3/files/{hash_}', content=data,
                                  headers=headers)
        self.check_response(resp, f'Uploading {filename}')
        if len(data) <= MAX_CACHED_BLOB:
            cache.set_blob(hash_, data)


def graphical_prompt_available():
    return bool((os.environ.get('DISPLAY') or os.environ.get('WAYLAND_DISPLAY'))
                and (shutil.which('zenity') or shutil.which('kdialog')))


def ask_graphically(text):
    """Ask for a line of text in a small window; None if cancelled."""
    if shutil.which('kdialog') and (os.environ.get('KDE_FULL_SESSION')
                                    or not shutil.which('zenity')):
        cmd = ['kdialog', '--title', 'rM Drive', '--inputbox', text]
    else:
        cmd = ['zenity', '--entry', '--title=rM Drive', f'--text={text}', '--width=420']
    result = subprocess.run(cmd, capture_output=True, text=True)
    if result.returncode != 0:
        return None
    return result.stdout.strip() or None


def choose_folder(title, start=None):
    """Let the user pick a folder in a dialog; None if cancelled or there is
    no way to ask."""
    if not (os.environ.get('DISPLAY') or os.environ.get('WAYLAND_DISPLAY')):
        return None
    start = str(start or Path.home())
    if shutil.which('kdialog') and (os.environ.get('KDE_FULL_SESSION')
                                    or not shutil.which('zenity')):
        cmd = ['kdialog', '--title', title, '--getexistingdirectory', start]
    elif shutil.which('zenity'):
        cmd = ['zenity', '--file-selection', '--directory', f'--title={title}',
               f'--filename={start.rstrip("/")}/']
    else:
        return None
    result = subprocess.run(cmd, capture_output=True, text=True)
    if result.returncode != 0:
        return None
    return result.stdout.strip() or None


def ask_question(text):
    """Ask a yes/no question in a small window.  True if confirmed; also True
    when there is no way to ask, since the user already chose the action."""
    if not (os.environ.get('DISPLAY') or os.environ.get('WAYLAND_DISPLAY')):
        return True
    if shutil.which('kdialog') and (os.environ.get('KDE_FULL_SESSION')
                                    or not shutil.which('zenity')):
        cmd = ['kdialog', '--title', 'rM Drive', '--warningyesno', text]
    elif shutil.which('zenity'):
        cmd = ['zenity', '--question', '--title=rM Drive', f'--text={text}', '--width=420',
               '--ok-label=Log out', '--cancel-label=Cancel']
    else:
        return True
    return subprocess.run(cmd, capture_output=True).returncode == 0


_client = None


def set_client(client):
    """Replace the global client (used by tests)."""
    global _client
    _client = client


async def get_client(allow_prompt=True):
    global _client
    if _client is None:
        _client = Client()
        if allow_prompt:
            await _client.prompt_register_device()
    return _client


def get_client_s(allow_prompt=True):
    return trio.run(get_client, allow_prompt)

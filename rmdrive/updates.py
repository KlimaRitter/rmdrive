# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Noticing and installing updates.

The installer records where rM Drive came from (repository, branch and commit)
in rmdrive-install.json in its environment.  Soon after starting, then once a
day (or when asked from the menu), rM Drive asks GitHub
for the newest commit on that branch, and offers an update if it differs.
The update runs the installer's --update mode, which needs no password.
"""

import json
import logging
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

import httpx

log = logging.getLogger(__name__)

CHECK_EVERY_SECONDS = 24 * 60 * 60
FIRST_CHECK_SECONDS = 5    # Soon after starting, once the network is up
GITHUB_RE = re.compile(r'github\.com[:/]([^/]+)/([^/]+?)(?:\.git)?/?$')


def install_info():
    """What the installer recorded, or None if rM Drive wasn't installed by it."""
    info = None
    # rmfuse-install.json: written by the installer before the rename
    for name in ('rmdrive-install.json', 'rmfuse-install.json'):
        try:
            info = json.loads((Path(sys.prefix) / name).read_text())
            break
        except (OSError, ValueError):
            pass
    if not isinstance(info, dict):
        return None
    if not info.get('commit') or not info.get('dir'):
        return None
    return info


def github_repo(url):
    m = GITHUB_RE.search(url or '')
    return (m.group(1), m.group(2)) if m else None


async def latest(info, transport=None):
    """Return (newest commit, number of new commits), or None if there is
    nothing newer or it can't be told."""
    repo = github_repo(info.get('repo'))
    if repo is None:
        return None
    owner, name = repo
    branch = info.get('branch') or 'master'
    kw = {'transport': transport} if transport else {}
    headers = {'accept': 'application/vnd.github+json', 'user-agent': 'rmdrive'}
    # The repository was renamed; GitHub redirects from the old name
    async with httpx.AsyncClient(timeout=30, follow_redirects=True, **kw) as client:
        resp = await client.get(f'https://api.github.com/repos/{owner}/{name}/commits/{branch}',
                                headers=headers)
        if resp.status_code != 200:
            log.debug(f'Update check failed with status {resp.status_code}')
            return None
        newest = resp.json().get('sha')
        if not newest or newest == info['commit']:
            return None
        count = None
        resp = await client.get(f'https://api.github.com/repos/{owner}/{name}/compare/'
                                f'{info["commit"]}...{newest}', headers=headers)
        if resp.status_code == 200:
            data = resp.json()
            if data.get('status') == 'behind' or data.get('ahead_by') == 0:
                return None  # The installed version is newer
            count = data.get('ahead_by')
        return newest, count


def start_update():
    """Start updating in the background.  Under the rM Drive service, the update
    runs as a separate unit, so it survives the restart of rM Drive.  Returns
    the process, or None when systemd runs it."""
    info = install_info()
    if info is None:
        raise RuntimeError('rM Drive was not installed with the installer')
    script = Path(info['dir']) / 'src' / 'install.sh'
    env = dict(os.environ, RMDRIVE_DIR=info['dir'], RMDRIVE_BRANCH=info.get('branch', 'master'),
               RMDRIVE_REPO=info.get('repo', ''))
    # An installer from before the rename reads these
    env.update(RMFUSE_DIR=env['RMDRIVE_DIR'], RMFUSE_BRANCH=env['RMDRIVE_BRANCH'],
               RMFUSE_REPO=env['RMDRIVE_REPO'])
    command = ['bash', str(script), '--update', '--restart']
    from .service import running_under_systemd
    if running_under_systemd() and shutil.which('systemd-run'):
        settings = [f'--setenv={k}={env[k]}' for k in ('RMDRIVE_DIR', 'RMDRIVE_BRANCH', 'RMDRIVE_REPO',
                                                         'RMFUSE_DIR', 'RMFUSE_BRANCH', 'RMFUSE_REPO')]
        subprocess.run(['systemd-run', '--user', '--collect', '--quiet',
                        '--unit=rmdrive-update', *settings, *command], check=True)
        return None
    return subprocess.Popen(command, env=env, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, start_new_session=True)


def last_seen_file():
    from .xdgdirs import xdg_cache_home
    return xdg_cache_home() / 'rmdrive' / 'last-version'


def updated_since_last_run():
    """True if the installed commit differs from the last time rM Drive ran
    (and remember the current one)."""
    info = install_info()
    if info is None:
        return False
    path = last_seen_file()
    try:
        before = path.read_text().strip()
    except OSError:
        before = None
    try:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(info['commit'])
    except OSError:
        pass
    return before is not None and before != info['commit']

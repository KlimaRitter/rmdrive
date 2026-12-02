# This file is part of RMfuse and is distributed under the MIT license.

"""The welcome and setup screens as a few small dialogs (zenity).

The same steps as the welcome page, without pictures: what RMfuse does, how
documents appear, backups, and starting and syncing.  Each answer is kept;
closing a dialog stops there and keeps what was chosen so far.
"""

import html
import logging
import shutil
import subprocess

from .preferences import MODES, REFRESH_CHOICES

log = logging.getLogger(__name__)

TITLE = 'Welcome to RMfuse'
WIDTH = '--width=520'
ICON_NAME = 'rmfuse'   # Installed with the app menu entry
# Short descriptions, to fit the list
MODE_SHORT = {'annot': 'Your handwriting drawn into the PDF. Best for reading and printing.',
              'orig': 'PDFs and EPUBs exactly as uploaded, without handwriting.',
              'raw': 'A .zip of everything the tablet stores, for copying documents.'}


def available():
    return shutil.which('zenity') is not None


def _icon_installed():
    """Our icon is in the icon theme (else zenity would show a broken image)."""
    import os
    from pathlib import Path
    dirs = [os.environ.get('XDG_DATA_HOME') or str(Path.home() / '.local/share')]
    dirs += (os.environ.get('XDG_DATA_DIRS') or '/usr/local/share:/usr/share').split(':')
    return any((Path(d) / 'icons/hicolor/scalable/apps/rmfuse.svg').exists() for d in dirs if d)


def _run(args):
    """Run zenity; returns (exit code, output)."""
    if args and args[0] in ('--question', '--info') and _icon_installed():
        args = [args[0], f'--icon={ICON_NAME}', *args[1:]]
    result = subprocess.run(['zenity', f'--title={TITLE}', *args],
                            capture_output=True, text=True)
    return result.returncode, result.stdout.strip()


def ask(current, choose_folder=None):
    """Go through the steps.  Returns (changes, open_folder_after)."""
    changes = {}
    esc = html.escape
    mountpoint = esc(current.get('mountpoint') or '~/remarkable')

    # 1. Welcome
    code, _ = _run(['--question', WIDTH, '--ok-label=Next', '--cancel-label=Close', '--text',
                    '<span size="large"><b>Your reMarkable documents, as a folder on this '
                    'computer.</b></span>\n\n'
                    f'Everything in your reMarkable Cloud appears in <tt>{mountpoint}</tt>, in '
                    'the same folders as on the tablet. Open it from the RMfuse icon in the top '
                    'bar.\n\n'
                    '• Copy a PDF or EPUB into the folder to send it to your tablet.\n'
                    '• Rename, move and make folders as usual; the tablet follows.\n'
                    '• Moving something to the trash puts it in the reMarkable trash.\n\n'
                    'The next steps set up how RMfuse works. You can change everything later '
                    'from <b>Welcome &amp; setup</b> in the menu.'])
    if code != 0:
        return changes, False

    # 2. How documents appear
    rows = []
    for value, label, text in MODES:
        rows += ['TRUE' if value == current.get('mode') else 'FALSE', value, label,
                 MODE_SHORT.get(value, text)]
    code, out = _run(['--list', '--radiolist', '--width=860', '--height=400',
                      '--text', 'How should documents appear in the folder?\n'
                      'You can switch at any time in the menu; this is what RMfuse starts with.',
                      '--column=', '--column=id', '--column=Show documents as',
                      '--column=What you get', '--hide-column=2', '--print-column=2',
                      '--ok-label=Next', '--cancel-label=Close', *rows])
    if code != 0:
        return changes, False
    if out in {m[0] for m in MODES}:
        changes['mode'] = out

    # 3. Backups
    code, _ = _run(['--question', WIDTH, '--ok-label=Keep backups', '--cancel-label=No backups',
                    '--text',
                    '<b>Backups</b>\n\n'
                    'RMfuse can keep a copy of every document on this computer. Whenever '
                    'something changes on the tablet, the changed documents are saved again.\n\n'
                    'Each document is saved as one <b>.zip</b> file, in the same folders as on '
                    'the tablet. It holds everything the tablet stores:\n'
                    '• the original PDF or EPUB, if there is one\n'
                    '• every page of handwriting, highlights and typed text\n'
                    '• page templates, page order and settings\n'
                    '• the document’s name\n\n'
                    'To restore a document, copy its .zip back into the reMarkable folder; '
                    'reMarkable’s own apps can import it too. Documents you delete on the tablet '
                    'stay in the backup.'])
    changes['backup_auto'] = code == 0
    if code == 0:
        folder = esc(current.get('backup_folder', ''))
        code, out = _run(['--question', WIDTH, '--ok-label=Use this folder',
                          '--extra-button=Choose another…', '--cancel-label=Close',
                          '--text', f'Backups are saved in\n\n<tt>{folder}</tt>'])
        if out == 'Choose another…' and choose_folder:
            chosen = choose_folder('Where should backups go?', current.get('backup_folder'))
            if chosen:
                changes['backup_folder'] = chosen
        elif code != 0:
            return changes, False

    # 4. Starting and syncing
    yes_no = lambda on: 'Yes|No' if on else 'No|Yes'  # The current answer comes first
    refresh = sorted(REFRESH_CHOICES, key=lambda c: c[0] != current.get('refresh_seconds'))
    form = ['--forms', WIDTH, '--separator=|', '--ok-label=Next', '--cancel-label=Close',
            '--text', 'Starting and syncing']
    if current.get('autostart_available'):
        form += ['--add-combo=Start at login', f'--combo-values={yes_no(current.get("autostart"))}']
    form += ['--add-combo=Check the cloud for changes',
             '--combo-values=' + '|'.join(label for _, label in refresh),
             '--add-combo=Look for updates once a day',
             f'--combo-values={yes_no(current.get("check_updates"))}']
    code, out = _run(form)
    if code != 0:
        return changes, False
    answers = out.split('|')
    if current.get('autostart_available'):
        start, answers = answers[0], answers[1:]
        if start:
            changes['autostart'] = start == 'Yes'
    if len(answers) == 2:
        labels = {label: value for value, label in REFRESH_CHOICES}
        if answers[0] in labels:
            changes['refresh_seconds'] = labels[answers[0]]
        if answers[1]:
            changes['check_updates'] = answers[1] == 'Yes'

    # 5. Done
    code, _ = _run(['--question', WIDTH, '--ok-label=Open reMarkable folder',
                    '--cancel-label=Close', '--text',
                    '<b>You’re all set.</b>\n\nThe RMfuse icon in the top bar shows what it is '
                    'doing: green when everything is in sync, blue while it works, red if '
                    'something is wrong.'])
    return changes, code == 0

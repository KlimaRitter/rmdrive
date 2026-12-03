# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Print layout facts about a document, to help fix annotation placement.

Usage: python -m rmdrive.diagnose DOCUMENT.zip

Get the zip from an rM Drive mount in raw mode.  Only sizes, settings and
coordinates are printed, not the document's text.
"""

import io
import json
import sys
import zipfile

from . import render

LAYOUT_KEYS = ('orientation', 'zoomMode', 'fileType', 'pageCount', 'formatVersion')


def main(path):
    zf = zipfile.ZipFile(path)
    names = zf.namelist()
    doc_id = next(n[:-len('.content')] for n in names if n.endswith('.content'))
    content = json.loads(zf.read(f'{doc_id}.content') or b'{}')
    print('Settings:')
    for key in sorted(content):
        if key in LAYOUT_KEYS or 'zoom' in key.lower() or 'orient' in key.lower() \
                or 'margin' in key.lower():
            print(f'  {key}: {content[key]!r}')

    base = None
    if f'{doc_id}.pdf' in names:
        from pdfrw import PdfReader
        base = PdfReader(io.BytesIO(zf.read(f'{doc_id}.pdf')))

    pages = render.page_order(content, base is not None)
    extra = {}
    if isinstance(content.get('cPages'), dict):
        extra = {p['id']: {k: v for k, v in p.items() if k not in ('id', 'idx')}
                 for p in content['cPages'].get('pages', [])}
    print(f'\n{len(pages)} pages')
    for n, (page_id, index) in enumerate(pages, 1):
        line = f'Page {n}:'
        if index is not None:
            page = base.pages[index]
            box = [round(float(v)) for v in page.inheritable.MediaBox]
            line += f' PDF page {index + 1}, box {box}, rotate {page.inheritable.Rotate or 0}'
        rm_name = f'{doc_id}/{page_id}.rm'
        if rm_name in names:
            data = zf.read(rm_name)
            try:
                bounds = render.read_page(data).bounds()
                fmt = 'v6' if render.is_v6(data) else 'old'
                if bounds:
                    line += (f'; {fmt} annotations x {bounds[0]:.0f}..{bounds[1]:.0f},'
                             f' y {bounds[2]:.0f}..{bounds[3]:.0f}')
            except render.RenderError as error:
                line += f'; unreadable annotations ({error})'
        print(line)
        if page_id in extra and any(k not in ('redir', 'deleted') for k in extra[page_id]):
            print(f'    page settings: {extra[page_id]}')


if __name__ == '__main__':
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])

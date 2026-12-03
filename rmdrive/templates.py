# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Page templates (lines, grids, dots, ...) behind notebook pages.

The tablet's templates live on the tablet, not in the cloud, and are
reMarkable's own work, so rM Drive doesn't ship them.  Instead:

  - If a template file of the same name is found in a templates folder
    (~/.local/share/rmdrive/templates, or rmrl's ~/.local/share/rmrl/templates),
    it is used.  Copy the folder /usr/share/remarkable/templates from the
    tablet there to have every template drawn exactly as on the tablet.  Both
    the current `.template` format and older `.svg`/`.png` files work.
  - Otherwise, the common kinds of template (lined, grid, dotted, checklist,
    with or without a margin) are drawn as simple patterns, with the
    tablet's spacing and positions.
  - Anything else is left blank.
"""

import json
import logging
import math
import os
import re
from pathlib import Path

log = logging.getLogger(__name__)

# Measurements of the tablet's own templates, in screen pixels (226 per inch).
# (spacing, position of the first line)
LINES = {'small': (52, 0), 'medium': (78.7, 177.8), 'large': (97, 162)}
GRIDS = {'small': (52, -25), 'medium': (78.3, 0), 'large': (104, -78)}
DOTS = {'small': (42.5, -21), 'medium': (78, -1), 'large': (78, -1)}
MARGIN_X = 478        # Margin line, from the left edge of the paper area
CHECKLIST_ROW = 97.4  # Checklist rows
CHECKLIST_TOP = 270   # First checkbox
CHECKLIST_BOX = 55    # Checkbox size
CHECKLIST_BOX_X = 86  # Left edge of the checkboxes
CHECKLIST_LINE_X = 211  # Where the line beside each box starts
CHECKLIST_DEADLINE_Y = 192  # The line for a deadline at the top
PAGE_W, PAGE_H = 1404, 1872
# The tablet lays its templates out from a square "paper" area centred on
# the page; this is its left edge, from the left edge of the page.
PAPER_X = PAGE_W / 2 - PAGE_H / 2

# The tablet's own portrait templates, as layers measured in screen pixels
# from the top left of the page:
#   ('hlines', spacing, first y, 'down'/'up'/'both', left end)
#   ('vlines', spacing, first x, 'right'/'both', top, bottom or None)
#   ('vline', x), ('line', x1, y1, x2, y2)
#   ('dots', spacing, first x, first y, 'down'/'up'/'both')
#   ('checklist',)
BUILTIN = {
    'P Lines small': [('hlines', 52, 0, 'down', 0)],
    'P Lines medium': [('hlines', 78.7, 177.8, 'down', 0)],
    'P Lines large': [('hlines', 97, 162, 'down', 0)],
    'P Lined heading': [('line', 218, 187, PAGE_W - 218, 187),
                        ('hlines', 78.7, 287, 'down', 0)],
    'P Lined top': [('hlines', 78.7, 1024, 'up', 0)],
    'P Lined bottom': [('hlines', 78.7, 1005, 'down', 0)],
    'P Margin small': [('hlines', 52, 154, 'down', 0), ('vline', PAPER_X + 478)],
    'P Margin medium': [('hlines', 78.7, 177.8, 'down', 0), ('vline', PAPER_X + 478)],
    'P Margin large': [('hlines', 97, 162, 'down', 0), ('vline', PAPER_X + 478)],
    'P Grid small': [('hlines', 52, 0, 'both', 0), ('vlines', 52, PAPER_X - 25, 'both', 0, None)],
    'P Grid medium': [('hlines', 78.3, 0, 'both', 0), ('vlines', 78.3, PAPER_X, 'both', 0, None)],
    'P Grid large': [('hlines', 104, 0, 'both', 0), ('vlines', 104, PAPER_X - 78, 'both', 0, None)],
    'P Grid margin med': [('hlines', 78.3, 0, 'both', PAPER_X + 469),
                          ('vlines', 78.3, PAPER_X + 469, 'right', 0, None)],
    'P Grid margin large': [('hlines', 104, 0, 'both', PAPER_X + 497),
                            ('vlines', 104, PAPER_X + 497, 'right', 0, None)],
    'P Grid top': [('hlines', 78.3, 939, 'up', 0), ('vlines', 78.3, PAPER_X, 'both', 0, 939)],
    'P Grid bottom': [('hlines', 78.3, 1010, 'down', 0),
                      ('vlines', 78.3, PAPER_X, 'both', 1010, None)],
    'P Dots S': [('dots', 42.5, PAPER_X - 21, 0, 'both')],
    'P Dots large': [('dots', 78, PAPER_X - 3, 0, 'both')],
    'P Dots S top': [('dots', 42.5, PAPER_X - 21, 977.5, 'up')],
    'P Dots S bottom': [('dots', 42.5, PAPER_X - 21, 978, 'down')],
    'P US College': [('hlines', 62, 176, 'down', 0),
                     ('vline', PAPER_X + 464), ('vline', PAPER_X + 474)],
    'P US Legal': [('hlines', 56.5, 186, 'down', 0),
                   ('vline', PAPER_X + 440), ('vline', PAPER_X + 450)],
    'P Checklist': [('checklist',)],
}


def template_dirs():
    data = Path(os.environ.get('XDG_DATA_HOME') or Path.home() / '.local' / 'share')
    return [data / 'rmdrive' / 'templates', data / 'rmfuse' / 'templates',
            data / 'rmrl' / 'templates']


def page_templates(doc_id, files):
    """Return {page id: template name} for a document's pages."""
    try:
        content = json.loads(files.get(f'{doc_id}.content') or b'{}')
    except ValueError:
        return {}
    result = {}
    cpages = content.get('cPages')
    if isinstance(cpages, dict):
        for page in cpages.get('pages', []):
            template = page.get('template')
            if isinstance(template, dict):
                template = template.get('value')
            if isinstance(template, str) and template:
                result[page['id']] = template
        if result:
            return result

    # Older documents: one template name per line in .pagedata
    names = (files.get(f'{doc_id}.pagedata') or b'').decode('utf-8', 'replace').splitlines()
    for i, page_id in enumerate(content.get('pages') or []):
        if i < len(names) and names[i].strip():
            result[page_id] = names[i].strip()
    return result


def describe(name):
    """Work out (kind, size, margin) for a template name, or None if it is
    not one we can draw.  Names look like "P Lines small", "LS Grid medium",
    "P Dots S", "P Checklist" or "Lined margin"."""
    if not name:
        return None
    words = re.findall(r'[a-z]+', name.lower())
    if words and words[0] in ('p', 'ls'):
        words = words[1:]
    text = ' '.join(words)
    if not words or text == 'blank':
        return None

    if 'checklist' in words or 'todo' in words or 'check' in words:
        kind = 'checklist'
    elif any(w.startswith('dot') for w in words):
        kind = 'dots'
    elif 'grid' in words or 'squared' in words or 'squares' in words:
        kind = 'grid'
    elif any(w in ('lines', 'lined', 'line', 'ruled', 'margin') for w in words):
        kind = 'lines'
    else:
        return None

    size = 'medium'
    for w in words:
        if w in ('small', 's', 'narrow'):
            size = 'small'
        elif w in ('large', 'l', 'wide', 'big'):
            size = 'large'
    margin = 'margin' in words
    return kind, size, margin


def find_template_file(name):
    for folder in template_dirs():
        for ext in ('.template', '.svg', '.png'):
            path = folder / f'{name}{ext}'
            if path.is_file():
                return path
    return None


def local_fingerprint():
    """Changes whenever template files are added, removed or changed."""
    result = []
    for folder in template_dirs():
        try:
            for path in sorted(folder.iterdir()):
                result.append((path.name, path.stat().st_mtime))
        except OSError:
            pass
    return result


def _draw_definition(c, definition, width_px, height_px, alpha):
    from . import template_format
    c.saveState()
    c.translate(-width_px / 2, 0)  # .template files start at the left
    try:
        template_format.draw(c, definition, PAGE_W, PAGE_H, max(height_px, PAGE_H), alpha)
    finally:
        c.restoreState()


def draw(c, name, width_px, height_px, alpha=0.3, cloud_templates=None):
    """Draw template `name` on canvas `c`, which is already transformed to
    screen pixels with the origin at the top centre of the page (y down).
    `cloud_templates` maps names to templates from the cloud.  Returns True
    if something was drawn."""
    if not name or alpha <= 0:
        return False
    if cloud_templates and name in cloud_templates:
        try:
            _draw_definition(c, cloud_templates[name], width_px, height_px, alpha)
            return True
        except Exception as error:
            log.warning(f'Could not draw template {name!r} from the cloud: {error}')
    path = find_template_file(name)
    if path is not None:
        try:
            if path.suffix == '.template':
                from . import template_format
                _draw_definition(c, template_format.load(path), width_px, height_px, alpha)
            else:
                _draw_file(c, path, width_px, height_px, alpha)
            return True
        except Exception as error:
            log.warning(f'Could not draw template file {path}: {error}')

    layers = BUILTIN.get(name) or _guess_layers(name)
    if not layers:
        if name.lower() != 'blank':
            log.debug(f'Template {name!r} unknown; leaving the page blank')
        return False
    c.saveState()
    c.translate(-width_px / 2, 0)  # Layouts are measured from the left edge
    c.setStrokeColorRGB(0, 0, 0)
    c.setFillColorRGB(0, 0, 0)
    c.setStrokeAlpha(alpha)
    c.setFillAlpha(alpha)
    c.setLineWidth(1.5)
    for layer in layers:
        _draw_layer(c, layer, width_px, height_px)
    c.restoreState()
    return True


def _steps(start, step, direction, low, high):
    """Positions from `start` in steps, going 'down'/'right', 'up' or 'both'."""
    first = start
    if direction in ('up', 'both'):
        first = start - math.floor((start - low) / step) * step
    last = start
    if direction in ('down', 'right', 'both'):
        last = start + math.floor((high - start) / step) * step
    count = int(round((last - first) / step)) + 1
    return [first + i * step for i in range(max(count, 0))]


def _draw_layer(c, layer, width, height):
    kind = layer[0]
    if kind == 'hlines':  # step, first y, direction, left end
        _, step, y0, direction, x0 = layer
        for y in _steps(y0, step, direction, 0, height):
            c.line(x0, y, width, y)
    elif kind == 'vlines':  # step, first x, direction, top, bottom
        _, step, x0, direction, top, bottom = layer
        bottom = height if bottom is None else bottom
        for x in _steps(x0, step, direction, 0, width):
            c.line(x, top, x, bottom)
    elif kind == 'vline':
        c.line(layer[1], 0, layer[1], height)
    elif kind == 'line':
        c.line(*layer[1:])
    elif kind == 'dots':  # step, first x, first y, direction of rows
        _, step, x0, y0, direction = layer
        xs = _steps(x0, step, 'both', 0, width)
        for y in _steps(y0, step, direction, 0, height):
            for x in xs:
                c.rect(x, y, 2.5, 2.5, stroke=0, fill=1)
    elif kind == 'checklist':
        # A line for the deadline at the top, then a box and line per row
        c.line(0, CHECKLIST_DEADLINE_Y, width, CHECKLIST_DEADLINE_Y)
        c.saveState()
        c.translate(PAGE_W / 2 + 522, 152 + 24 * 0.8)
        c.scale(1, -1)
        c.setFont('Helvetica', 24)
        c.drawString(0, 0, 'Deadline')
        c.restoreState()
        y = CHECKLIST_TOP
        while y < height:
            c.rect(CHECKLIST_BOX_X, y, CHECKLIST_BOX, CHECKLIST_BOX, stroke=1, fill=0)
            c.line(CHECKLIST_LINE_X, y + CHECKLIST_BOX, width, y + CHECKLIST_BOX)
            y += CHECKLIST_ROW


def _guess_layers(name):
    """Layers for a template we don't know, guessed from its name."""
    shape = describe(name)
    if shape is None or name.startswith('LS '):
        return None
    kind, size, margin = shape
    if kind == 'lines':
        step, top = LINES[size]
        layers = [('hlines', step, top, 'down', 0)]
    elif kind == 'grid':
        step, offset = GRIDS[size]
        layers = [('hlines', step, 0, 'both', 0), ('vlines', step, PAPER_X + offset, 'both', 0, None)]
    elif kind == 'dots':
        step, offset = DOTS[size]
        layers = [('dots', step, PAPER_X + offset, 0, 'both')]
    else:
        layers = [('checklist',)]
    if margin:
        layers.append(('vline', PAPER_X + MARGIN_X))
    return layers


def _draw_file(c, path, width_px, height_px, alpha):
    """Draw a template file, scaled to the page width, from the top, then
    fade it by covering it with translucent white."""
    c.saveState()
    if path.suffix == '.svg':
        from svglib.svglib import svg2rlg
        from reportlab.graphics import renderPDF
        drawing = svg2rlg(str(path))
        scale = width_px / drawing.width
        # The canvas has y pointing down; drawings expect it up
        c.translate(-width_px / 2, drawing.height * scale)
        c.scale(scale, -scale)
        renderPDF.draw(drawing, c, 0, 0)
    else:
        from reportlab.lib.utils import ImageReader
        image = ImageReader(str(path))
        w, h = image.getSize()
        draw_h = h * width_px / w
        c.translate(-width_px / 2, draw_h)
        c.scale(1, -1)
        c.drawImage(image, 0, 0, width_px, draw_h, mask='auto')
    c.restoreState()
    if alpha < 1:
        c.saveState()
        c.setFillColorRGB(1, 1, 1)
        c.setFillAlpha(1 - alpha)
        c.rect(-width_px / 2, 0, width_px, height_px, stroke=0, fill=1)
        c.restoreState()

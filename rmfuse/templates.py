# This file is part of RMfuse and is distributed under the MIT license.

"""Page templates (lines, grids, dots, ...) behind notebook pages.

The tablet's templates live on the tablet, not in the cloud, and are
reMarkable's own work, so RMfuse doesn't ship them.  Instead:

  - If a template file of the same name is found in a templates folder
    (~/.local/share/rmfuse/templates, or rmrl's ~/.local/share/rmrl/templates),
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


def template_dirs():
    data = Path(os.environ.get('XDG_DATA_HOME') or Path.home() / '.local' / 'share')
    return [data / 'rmfuse' / 'templates', data / 'rmrl' / 'templates']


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

    shape = describe(name)
    if shape is None:
        if name.lower() != 'blank':
            log.debug(f'Template {name!r} unknown; leaving the page blank')
        return False
    kind, size, margin = shape
    left, right = -width_px / 2, width_px / 2
    # The tablet lays its templates out from a square "paper" area centred
    # on the page; this is its left edge, relative to the page centre.
    paper_x = -PAGE_H / 2

    c.saveState()
    c.setStrokeColorRGB(0, 0, 0)
    c.setFillColorRGB(0, 0, 0)
    c.setStrokeAlpha(alpha)
    c.setFillAlpha(alpha)
    c.setLineWidth(2)

    def repeat(start, step, low, high):
        value = start - math.ceil((start - low) / step) * step
        while value <= high:
            yield value
            value += step

    if kind == 'lines':
        step, top = LINES[size]
        for y in repeat(top, step, top, height_px):
            c.line(left, y, right, y)
    elif kind == 'checklist':
        # A line for the deadline at the top, then a box and line per row
        c.line(left, CHECKLIST_DEADLINE_Y, right, CHECKLIST_DEADLINE_Y)
        c.saveState()
        c.translate(left + PAGE_W / 2 + 522, 152 + 24 * 0.8)
        c.scale(1, -1)
        c.setFont('Helvetica', 24)
        c.drawString(0, 0, 'Deadline')
        c.restoreState()
        y = CHECKLIST_TOP
        while y < height_px:
            c.rect(left + CHECKLIST_BOX_X, y, CHECKLIST_BOX, CHECKLIST_BOX, stroke=1, fill=0)
            line_y = y + CHECKLIST_BOX
            c.line(left + CHECKLIST_LINE_X, line_y, right, line_y)
            y += CHECKLIST_ROW
    elif kind == 'grid':
        step, offset = GRIDS[size]
        for x in repeat(paper_x + offset, step, left, right):
            c.line(x, 0, x, height_px)
        for y in repeat(0, step, 0, height_px):
            c.line(left, y, right, y)
    elif kind == 'dots':
        step, offset = DOTS[size]
        for y in repeat(0, step, 0, height_px):
            for x in repeat(paper_x + offset, step, left, right):
                c.rect(x, y, 2.5, 2.5, stroke=0, fill=1)

    if margin:
        x = paper_x + MARGIN_X
        c.line(x, 0, x, height_px)
    c.restoreState()
    return True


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

# This file is part of RMfuse and is distributed under the MIT license.

"""Page templates (lines, grids, dots, ...) behind notebook pages.

The tablet's template images live on the tablet, not in the cloud, and are
reMarkable's own artwork, so RMfuse can't use them directly.  Instead:

  - If a template file of the same name is found in a templates folder
    (~/.local/share/rmfuse/templates, or rmrl's ~/.local/share/rmrl/templates),
    it is used.  Copy the folder /usr/share/remarkable/templates from the
    tablet to use reMarkable's own artwork, including calendars and the like.
  - Otherwise, common kinds of template (lined, grid, dotted, checklist, with
    or without a margin) are recognised by name and drawn as simple patterns.
  - Anything else is left blank.
"""

import json
import logging
import os
import re
from pathlib import Path

log = logging.getLogger(__name__)

# Pattern colour: the light grey of the tablet's own templates
LINE_GREY = (0.62, 0.62, 0.62)

# Spacing in screen pixels (226 per inch, about 8.9 per millimetre)
SPACINGS = {
    'lines': {'small': 53, 'medium': 75, 'large': 98},
    'grid': {'small': 44, 'medium': 62, 'large': 89},
    'dots': {'small': 44, 'medium': 62, 'large': 89},
}
TOP_MARGIN = 150     # Where ruled lines start, in pixels from the top
SIDE_MARGIN = 120    # Position of a margin line, in pixels from the left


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
        for ext in ('.svg', '.png'):
            path = folder / f'{name}{ext}'
            if path.is_file():
                return path
    return None


def draw(c, name, width_px, height_px, alpha=0.3):
    """Draw template `name` on canvas `c`, which is already transformed to
    screen pixels with the origin at the top centre of the page (y down).
    Returns True if something was drawn."""
    if not name or alpha <= 0:
        return False
    path = find_template_file(name)
    if path is not None:
        try:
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

    c.saveState()
    c.setStrokeColorRGB(*LINE_GREY)
    c.setFillColorRGB(*LINE_GREY)
    c.setStrokeAlpha(min(1.0, alpha * 2))
    c.setFillAlpha(min(1.0, alpha * 2))
    c.setLineWidth(2)

    if kind in ('lines', 'checklist'):
        step = SPACINGS['lines'][size if kind == 'lines' else 'large']
        y = TOP_MARGIN
        while y < height_px - step / 2:
            c.line(left, y, right, y)
            if kind == 'checklist':
                box = step * 0.45
                c.rect(left + 70, y - step / 2 - box / 2, box, box, stroke=1, fill=0)
            y += step
    elif kind == 'grid':
        step = SPACINGS['grid'][size]
        x = -(int(width_px / 2 / step)) * step
        while x <= right:
            c.line(x, 0, x, height_px)
            x += step
        y = step
        while y < height_px:
            c.line(left, y, right, y)
            y += step
    elif kind == 'dots':
        step = SPACINGS['dots'][size]
        x0 = -(int(width_px / 2 / step)) * step
        y = step
        while y < height_px:
            x = x0
            while x <= right:
                c.circle(x, y, 2.6, stroke=0, fill=1)
                x += step
            y += step

    if margin:
        c.setStrokeColorRGB(0.85, 0.45, 0.45)
        c.line(left + SIDE_MARGIN, 0, left + SIDE_MARGIN, height_px)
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

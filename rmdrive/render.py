# Copyright 2025 rM Drive contributors
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).

"""Render reMarkable documents, with their annotations, as PDF.

This handles the page format written by reMarkable software 3.0 and later
(version 6 of the `.lines` format, read with rmscene), as well as the older
versions 3 and 5, so documents that mix both can be rendered.

The pen models are adapted from rmc (https://github.com/ricklupton/rmc,
MIT license), which took them from maxio.

Known approximations:
  - Page templates are drawn as simple patterns unless the tablet's own
    template files are available (see templates.py).
"""

import io
import json
import logging
import math
import struct
from dataclasses import dataclass
from pathlib import Path
from typing import Dict, List, Optional, Tuple

from reportlab.pdfgen import canvas as rl_canvas

log = logging.getLogger(__name__)

SCREEN_WIDTH = 1404
SCREEN_HEIGHT = 1872
SCREEN_DPI = 226
NOTEBOOK_SCALE = 72 / SCREEN_DPI   # PDF points per screen pixel

V6_HEADER = b'reMarkable .lines file, version=6'
OLD_HEADER = b'reMarkable .lines file, version='

# Tool numbers, shared by all versions of the format
PAINTBRUSH = (0, 12)
PENCIL = (1, 14)
BALLPOINT = (2, 15)
MARKER = (3, 16)
FINELINER = (4, 17)
HIGHLIGHTER = (5, 18)
ERASER = (6,)
MECHANICAL_PENCIL = (7, 13)
ERASE_AREA = (8,)
CALLIGRAPHY = (21,)
SHADER = (23,)

# Highlighter colours as the tablet shows them, where they differ from pens
HIGHLIGHTER_PALETTE = {3: (255, 237, 117)}

PALETTE = {
    0: (0, 0, 0),          # black
    1: (144, 144, 144),    # gray
    2: (255, 255, 255),    # white
    3: (251, 247, 25),     # yellow
    4: (0, 255, 0),        # green
    5: (255, 192, 203),    # pink
    6: (78, 105, 201),     # blue
    7: (179, 62, 57),      # red
    8: (125, 125, 125),    # gray overlap
    9: (255, 232, 110),    # highlight (real colour is in color_rgba)
    10: (161, 216, 125),   # green 2
    11: (139, 208, 229),   # cyan
    12: (183, 130, 205),   # magenta
    13: (247, 232, 81),    # yellow 2
}


# Highlighters are multiplied with the page, so they can be fairly strong
HIGHLIGHT_ALPHA = 0.75


_FINGERPRINT = None


def renderer_fingerprint():
    """Changes whenever the code that draws pages changes, so that saved
    renders from an older version are redrawn."""
    global _FINGERPRINT
    if _FINGERPRINT is None:
        import hashlib
        from pathlib import Path
        h = hashlib.sha256()
        here = Path(__file__).parent
        for name in ('render.py', 'templates.py', 'template_format.py'):
            try:
                h.update((here / name).read_bytes())
            except OSError:
                h.update(name.encode())
        _FINGERPRINT = h.hexdigest()[:16]
    return _FINGERPRINT


class RenderError(Exception):
    pass


@dataclass
class Point:
    """A point, in the units rmscene uses: x and y in screen pixels (x
    measured from the centre of the page), speed * 4, direction in 0-255,
    width * 4 and pressure in 0-255."""
    x: float
    y: float
    speed: float
    direction: float
    width: float
    pressure: float


@dataclass
class Stroke:
    tool: int
    color: int
    thickness: float
    points: List[Point]
    rgba: Optional[Tuple[int, int, int, int]] = None


@dataclass
class Highlight:
    """Highlighted text in a PDF or EPUB."""
    color: int
    rects: List[Tuple[float, float, float, float]]
    rgba: Optional[Tuple[int, int, int, int]] = None


@dataclass
class TextLine:
    x: float
    y: float
    text: str
    size: float
    font: str = 'sans'     # 'serif', 'sans' or 'sans-bold'


@dataclass
class PageContent:
    strokes: List[Stroke]
    highlights: List[Highlight]
    text: List[TextLine]

    def bounds(self):
        xs, ys = [], []
        for s in self.strokes:
            xs.extend(p.x for p in s.points)
            ys.extend(p.y for p in s.points)
        for h in self.highlights:
            for x, y, w, hh in h.rects:
                xs.extend((x, x + w))
                ys.extend((y, y + hh))
        for t in self.text:
            xs.append(t.x)
            ys.append(t.y)
        if not xs:
            return None
        return min(xs), max(xs), min(ys), max(ys)


# Reading pages -----------------------------------------------------------------

def is_v6(data):
    return data.startswith(V6_HEADER)


def read_page(data: bytes) -> PageContent:
    if is_v6(data):
        return _read_v6(data)
    if data.startswith(OLD_HEADER):
        return _read_old(data)
    raise RenderError('Unknown page format')


def _read_old(data: bytes) -> PageContent:
    """Versions 3 and 5 of the .lines format."""
    version = int(data[len(OLD_HEADER):len(OLD_HEADER) + 1])
    if version not in (3, 5):
        raise RenderError(f'Unsupported .lines version {version}')
    offset = 43
    try:
        n_layers, = struct.unpack_from('<I', data, offset)
        offset += 4
        strokes = []
        for _ in range(n_layers):
            n_strokes, = struct.unpack_from('<I', data, offset)
            offset += 4
            for _ in range(n_strokes):
                if version == 3:
                    pen, color, _, thickness, n_seg = struct.unpack_from('<IIIfI', data, offset)
                    offset += 20
                else:
                    pen, color, _, thickness, _, n_seg = struct.unpack_from('<IIIfII', data, offset)
                    offset += 24
                points = []
                for _ in range(n_seg):
                    x, y, speed, tilt, width, pressure = struct.unpack_from('<ffffff', data, offset)
                    offset += 24
                    points.append(Point(x - SCREEN_WIDTH / 2, y, speed * 4,
                                        255 * tilt / (2 * math.pi), width * 4, pressure * 255))
                if pen in HIGHLIGHTER and color not in (3, 4, 5):
                    # Old highlighters were yellow; later ones could be
                    # yellow, green or pink (3, 4, 5)
                    color = 9
                strokes.append(Stroke(pen, color, thickness, points))
    except struct.error:
        raise RenderError('Page data is truncated')
    return PageContent(strokes, [], [])


def _read_v6(data: bytes) -> PageContent:
    try:
        from rmscene import read_tree
        from rmscene import scene_items as si
    except ImportError as error:
        raise RenderError(f'rmscene is needed to render this document: {error}')

    try:
        tree = read_tree(io.BytesIO(data))
    except Exception as error:
        raise RenderError(f'Could not read page: {error}')

    text_lines, anchors = _read_text(tree)
    strokes, highlights = [], []

    def anchor_offset(group):
        if group.anchor_id is None or group.anchor_origin_x is None:
            return 0.0, 0.0
        return group.anchor_origin_x.value, anchors.get(group.anchor_id.value, 0.0)

    def walk(group, ox, oy):
        dx, dy = anchor_offset(group)
        ox, oy = ox + dx, oy + dy
        for child in group.children.values():
            if isinstance(child, si.Group):
                walk(child, ox, oy)
            elif isinstance(child, si.Line):
                points = [Point(p.x + ox, p.y + oy, p.speed, p.direction, p.width, p.pressure)
                          for p in child.points]
                strokes.append(Stroke(int(child.tool), int(child.color), child.thickness_scale,
                                      points, getattr(child, 'color_rgba', None)))
            elif isinstance(child, si.GlyphRange):
                rects = [(r.x + ox, r.y + oy, r.w, r.h) for r in child.rectangles]
                highlights.append(Highlight(int(child.color), rects,
                                            getattr(child, 'color_rgba', None)))

    walk(tree.root, 0.0, 0.0)
    return PageContent(strokes, highlights, text_lines)


# Typed text.  Offsets and line heights as found by rmc; sizes and fonts
# measured against the tablet: headings are set in a book serif, the rest in
# a humanist sans.  EB Garamond and Noto Sans (both OFL, shipped in fonts/)
# match them closely.
TEXT_TOP_Y = -88
LINE_HEIGHTS = {1: 70, 2: 150, 3: 70, 4: 35, 5: 35, 6: 35, 7: 35}
TEXT_SIZES = {2: 68}            # heading; everything else 30
TEXT_FONTS = {2: 'serif', 3: 'sans-bold'}
BULLETS = {4: '•  ', 5: '    ◦  '}
# Drawings can be anchored to the start or the end of the typed text
TEXT_START_ANCHOR = 281474976710654
TEXT_END_ANCHOR = 281474976710655
FONT_DIR = Path(__file__).parent / 'fonts'
FONT_FILES = {'serif': 'EBGaramond-Regular.ttf', 'sans': 'NotoSans-Regular.ttf', 'sans-bold': 'NotoSans-Bold.ttf'}
_registered_fonts = {}


def pdf_font(kind):
    """The reportlab name of one of our fonts (registered on first use), or a
    built-in font if it can't be loaded."""
    if kind not in _registered_fonts:
        name = 'rmdrive-' + kind
        try:
            from reportlab.pdfbase import pdfmetrics
            from reportlab.pdfbase.ttfonts import TTFont
            pdfmetrics.registerFont(TTFont(name, str(FONT_DIR / FONT_FILES[kind])))
        except Exception as error:
            log.warning(f'Could not load the {kind} font: {error}')
            name = {'serif': 'Times-Roman', 'sans-bold': 'Helvetica-Bold'}.get(kind, 'Helvetica')
        _registered_fonts[kind] = name
    return _registered_fonts[kind]


def _read_text(tree):
    """Return lines of typed text, and the y positions of text anchors."""
    from rmscene.scene_items import CrdtId
    top = 234 + TEXT_TOP_Y   # Where text starts on a page without any
    anchors = {CrdtId(0, TEXT_START_ANCHOR): top, CrdtId(0, TEXT_END_ANCHOR): top}
    lines = []
    text = getattr(tree, 'root_text', None)
    if text is None:
        return lines, anchors
    try:
        from rmscene.text import TextDocument
        doc = TextDocument.from_scene_item(text)
    except Exception as error:
        log.warning(f'Could not read typed text: {error}')
        return lines, anchors

    y = text.pos_y + TEXT_TOP_Y
    anchors[CrdtId(0, TEXT_START_ANCHOR)] = y
    for paragraph in doc.contents:
        style = int(getattr(paragraph.style, 'value', paragraph.style))
        anchors[paragraph.start_id] = y
        # Drawings anchored to the end of the text sit where the last
        # paragraph starts (measured against the tablet)
        anchors[CrdtId(0, TEXT_END_ANCHOR)] = y
        for sub in paragraph.contents:
            for k in getattr(sub, 'i', []):
                anchors[k] = y
        y += LINE_HEIGHTS.get(style, 70)
        content = str(paragraph).strip()
        if content:
            lines.append(TextLine(text.pos_x, y, BULLETS.get(style, '') + content,
                                  TEXT_SIZES.get(style, 30), TEXT_FONTS.get(style, 'sans')))
    return lines, anchors


# Pens ---------------------------------------------------------------------------

def _clamp(v):
    return min(max(v, 0.0), 1.0)


def _tilt(direction):
    return direction * 2 * math.pi / 255


def stroke_segments(stroke: Stroke):
    """Yield (points, width_px, rgb, alpha) for the pieces of a stroke."""
    tool = stroke.tool
    base = stroke.thickness
    rgb = PALETTE.get(stroke.color, (0, 0, 0))
    if tool in HIGHLIGHTER:
        rgb = HIGHLIGHTER_PALETTE.get(stroke.color, rgb)
    if stroke.rgba and (stroke.color == 9 or tool in HIGHLIGHTER + SHADER):
        rgb = tuple(stroke.rgba[:3])
    if tool in ERASER + ERASE_AREA:
        return

    alpha = 1.0
    seg_len = 1000
    width_fn = None
    color_fn = None
    alpha_fn = None

    if tool in FINELINER:
        width_fn = lambda p, last: base * 1.8  # noqa: E731
    elif tool in BALLPOINT:
        seg_len = 5
        width_fn = lambda p, last: ((0.5 + p.pressure / 255) + p.width / 4  # noqa: E731
                                    - 0.5 * (p.speed / 4) / 50)
        if stroke.color == 0:
            def color_fn(p):
                intensity = _clamp(-0.1 * (p.speed / 4) / 35 + 1.2 * p.pressure / 255 + 0.5)
                return (min(int(abs(intensity - 1) * 255), 60),) * 3
    elif tool in MARKER:
        seg_len = 3
        width_fn = lambda p, last: 0.9 * (p.width / 4 - 0.4 * _tilt(p.direction)) + 0.1 * last  # noqa: E731
    elif tool in PENCIL:
        seg_len = 2

        def width_fn(p, last):
            w = 0.7 * (((0.8 * base) + (0.5 * p.pressure / 255)) * (p.width / 4)
                       - 0.25 * _tilt(p.direction) ** 1.8 - 0.6 * (p.speed / 4) / 50)
            return min(w, base * 10)
        alpha_fn = lambda p: _clamp(-0.1 * (p.speed / 4) / 35 + p.pressure / 255) - 0.1  # noqa: E731
    elif tool in MECHANICAL_PENCIL:
        width_fn = lambda p, last: base ** 2  # noqa: E731
        alpha = 0.7
    elif tool in PAINTBRUSH:
        seg_len = 2
        # Measured against the tablet: about 0.6 of rmc's brush width
        width_fn = lambda p, last: 0.42 * ((1 + 1.4 * p.pressure / 255) * (p.width / 4)  # noqa: E731
                                           - 0.5 * _tilt(p.direction) - (p.speed / 4) / 50)
    elif tool in HIGHLIGHTER:
        width_fn = lambda p, last: max(p.width / 4, 15)  # noqa: E731
        alpha = HIGHLIGHT_ALPHA
    elif tool in SHADER:
        width_fn = lambda p, last: max(p.width / 4, 12)  # noqa: E731
        alpha = 0.35
    else:  # Calligraphy and anything new
        seg_len = 2 if tool in CALLIGRAPHY else 1000
        width_fn = lambda p, last: p.width / 4 if p.width else base * 2  # noqa: E731

    points = stroke.points
    if not points:
        return
    last_width = 0.0
    for start in range(0, len(points), seg_len):
        piece = points[max(start - 1, 0):start + seg_len]
        p = points[start]
        width = max(width_fn(p, last_width), 0.5)
        color = color_fn(p) if color_fn else rgb
        a = alpha_fn(p) if alpha_fn else alpha
        last_width = width
        if a > 0:
            yield piece, width, color, a


# Drawing ------------------------------------------------------------------------

def _marker_alpha(stroke, on_pdf):
    """How opaque a highlighter or shader stroke is."""
    if stroke.tool in HIGHLIGHTER:
        return 0.9 if on_pdf else 1.0
    return 0.35 if on_pdf else 0.5


def _draw_strokes(c, strokes, on_pdf=None):
    """Draw strokes.  With `on_pdf` set (True or False), they are
    highlighters or shaders, drawn with marker opacity."""
    for stroke in strokes:
        c.setLineCap(2 if stroke.tool in HIGHLIGHTER else 1)
        for points, width, rgb, alpha in stroke_segments(stroke):
            if on_pdf is not None:
                alpha = _marker_alpha(stroke, on_pdf)
            c.setStrokeColorRGB(*(v / 255 for v in rgb))
            c.setStrokeAlpha(alpha)
            c.setLineWidth(width)
            path = c.beginPath()
            path.moveTo(points[0].x, points[0].y)
            if len(points) == 1:
                path.lineTo(points[0].x + 0.01, points[0].y)
            for p in points[1:]:
                path.lineTo(p.x, p.y)
            c.drawPath(path, stroke=1, fill=0)


def _draw_page(c, content: PageContent, page_w, page_h, scale, template=None,
               template_alpha=0.3, on_pdf=False, cloud_templates=None, transform=None):
    """Draw `content` on a reportlab canvas page of page_w x page_h points,
    where `scale` is points per screen pixel, over page template `template`.
    `transform` replaces the usual placement (top centre, x to the right and
    y down) with another mapping of screen coordinates to the page."""
    c.saveState()
    if transform:
        c.transform(*transform)
    else:
        c.translate(page_w / 2, page_h)
        c.scale(scale, -scale)
    if template:
        from . import templates
        templates.draw(c, template, page_w / scale, page_h / scale, template_alpha,
                       cloud_templates)
    c.setLineCap(1)
    c.setLineJoin(1)

    # Highlighters and shaders sit under the ink, as on the tablet, so they
    # are drawn first, in the order they were made.  On notebook pages,
    # highlighters are solid colours and shaders see-through, as on the
    # tablet.  On PDF pages, they are multiplied with the page, so the
    # printed text under them stays readable.
    markers = [s for s in content.strokes if s.tool in HIGHLIGHTER + SHADER]
    pens = [s for s in content.strokes if s.tool not in HIGHLIGHTER + SHADER]

    if on_pdf:
        c.setBlendMode('Multiply')
    for h in content.highlights:
        rgb = (tuple(h.rgba[:3]) if h.rgba else
               HIGHLIGHTER_PALETTE.get(h.color) or PALETTE.get(h.color, PALETTE[9]))
        c.setFillColorRGB(*(v / 255 for v in rgb))
        # Solid on notebook pages, as the tablet shows them
        c.setFillAlpha(HIGHLIGHT_ALPHA if on_pdf else 1.0)
        for x, y, w, hh in h.rects:
            c.rect(x, y, w, hh, stroke=0, fill=1)
    c.setFillAlpha(1)
    _draw_strokes(c, markers, on_pdf=bool(on_pdf))
    c.setBlendMode('Normal')
    _draw_strokes(c, pens)
    c.setStrokeAlpha(1)


    c.setFillColorRGB(0, 0, 0)
    for line in content.text:
        c.saveState()
        c.translate(line.x, line.y)
        c.scale(1, -1)
        c.setFont(pdf_font(line.font), line.size)
        c.drawString(0, 0, line.text)
        c.restoreState()
    c.restoreState()


# Documents ----------------------------------------------------------------------

def _page_box(page):
    """The visible area of a PDF page: its CropBox, within its MediaBox."""
    media = [float(v) for v in page.inheritable.MediaBox]
    crop = page.inheritable.CropBox
    if not crop:
        return media
    crop = [float(v) for v in crop]
    return [max(media[0], crop[0]), max(media[1], crop[1]),
            min(media[2], crop[2]), min(media[3], crop[3])]


def old_pdf_placement(box, rotate=0):
    """Where handwriting in the old page format (before software 3.0) lies on
    a PDF page with visible area `box`.

    The tablet showed the page as large as fitted the screen, from the top
    left corner; wide pages were turned a quarter to the left.  The page is
    extended to the screen's shape, to the right or bottom of the screen,
    so no handwriting is cut off.  Returns (scale in points per screen
    pixel, the extended box, the drawing transform for _draw_page)."""
    x0, y0, x1, y1 = box
    w, h = x1 - x0, y1 - y0
    turned = (w > h) != (rotate % 180 == 90)
    screen_ratio = SCREEN_WIDTH / SCREEN_HEIGHT
    if not turned:
        if w / h <= screen_ratio:
            s = h / SCREEN_HEIGHT
            x1 = x0 + SCREEN_WIDTH * s          # Extra space to the right
        else:
            s = w / SCREEN_WIDTH
            y0 = y1 - SCREEN_HEIGHT * s         # Extra space at the bottom
        width = x1 - x0
        # Screen x is measured from the centre, y down from the top
        transform = (s, 0, 0, -s, width / 2, y1 - y0)
    else:
        # The screen's top is the page's right edge, its left the page's top
        if h / w <= screen_ratio:
            s = w / SCREEN_HEIGHT
            y0 = y1 - SCREEN_WIDTH * s          # Screen's right: the page bottom
        else:
            s = h / SCREEN_WIDTH
            x0 = x1 - SCREEN_HEIGHT * s         # Screen's bottom: the page's left
        height = y1 - y0
        # page x = (screen height - screen y) * s; page y = height - (screen x) * s
        transform = (0, -s, -s, 0, SCREEN_HEIGHT * s, height - SCREEN_WIDTH / 2 * s)
    return s, [x0, y0, x1, y1], transform


def page_order(content: dict, has_base: bool):
    """Return a list of (page id, base PDF page index or None)."""
    pages = []
    cpages = content.get('cPages')
    if isinstance(cpages, dict) and cpages.get('pages'):
        for page in cpages['pages']:
            if (page.get('deleted') or {}).get('value'):
                continue
            redir = (page.get('redir') or {}).get('value')
            index = redir if has_base and isinstance(redir, int) and redir >= 0 else None
            pages.append((page['id'], index))
        return pages

    redirect = content.get('redirectionPageMap') or []
    for i, page_id in enumerate(content.get('pages') or []):
        index = redirect[i] if i < len(redirect) else i
        pages.append((page_id, index if has_base and index >= 0 else None))
    return pages


def render(doc_id: str, files: Dict[str, bytes], progress_cb=None,
           template_alpha=0.3, cloud_templates=None) -> io.BytesIO:
    """Render a document, given its files, as a PDF.  `template_alpha` is how
    strongly page templates show (0 hides them)."""
    import warnings
    with warnings.catch_warnings():
        # pdfrw has old-style string escapes
        warnings.simplefilter('ignore', SyntaxWarning)
        from pdfrw import PageMerge, PdfReader, PdfWriter
    from . import templates

    try:
        content = json.loads(files.get(f'{doc_id}.content') or b'{}')
    except ValueError:
        content = {}
    base_data = files.get(f'{doc_id}.pdf')
    base = None
    if base_data:
        try:
            base = PdfReader(io.BytesIO(base_data))
        except Exception as error:
            raise RenderError(f'Could not read the PDF: {error}')

    pages = page_order(content, base is not None)
    page_templates = templates.page_templates(doc_id, files)
    if not pages and base is not None:
        pages = [(None, i) for i in range(len(base.pages))]
    if not pages:  # An empty notebook: one blank page
        pages = [(None, None)]

    # Draw all annotations into one PDF, one page per output page
    overlay_buf = io.BytesIO()
    c = rl_canvas.Canvas(overlay_buf, pageCompression=1)
    plan = []  # (base page index or None, overlay page index or None, new box or None)
    n_overlay = 0
    for i, (page_id, index) in enumerate(pages):
        rm = files.get(f'{doc_id}/{page_id}.rm') if page_id else None
        page_content = None
        if rm:
            try:
                page_content = read_page(rm)
            except RenderError as error:
                log.warning(f'Skipping annotations on page {i + 1}: {error}')

        transform = new_box = None
        if index is not None and index < len(base.pages):
            if page_content is None or not (page_content.strokes or page_content.highlights
                                            or page_content.text):
                plan.append((index, None, None))
                continue
            base_page = base.pages[index]
            if not is_v6(rm):
                # Written before software 3.0: the page filled the screen
                scale, new_box, transform = old_pdf_placement(
                    _page_box(base_page), int(base_page.inheritable.Rotate or 0))
                page_w, page_h = new_box[2] - new_box[0], new_box[3] - new_box[1]
            else:
                x0, y0, x1, y1 = (float(v) for v in base_page.inheritable.MediaBox)
                page_w, page_h = x1 - x0, y1 - y0
                # Annotations are stored at the screen's resolution, whatever
                # the size of the page, measured from the top centre of the page.
                scale = NOTEBOOK_SCALE
        else:
            index = None
            scale = NOTEBOOK_SCALE
            width_px, height_px = SCREEN_WIDTH, SCREEN_HEIGHT
            bounds = page_content.bounds() if page_content else None
            if bounds:
                xmin, xmax, _, ymax = bounds
                width_px = max(width_px, 2 * max(abs(xmin), abs(xmax)) + 20)
                height_px = max(height_px, ymax + 40)
            page_w, page_h = width_px * scale, height_px * scale

        c.setPageSize((page_w, page_h))
        template = page_templates.get(page_id) if index is None else None
        if page_content is not None or template:
            _draw_page(c, page_content or PageContent([], [], []), page_w, page_h, scale,
                       template, template_alpha, on_pdf=index is not None,
                       cloud_templates=cloud_templates, transform=transform)
        c.showPage()
        plan.append((index, n_overlay, new_box))
        n_overlay += 1
        if progress_cb:
            progress_cb((i + 1) / len(pages) * 90)

    if n_overlay == 0 and base_data:
        return io.BytesIO(base_data)
    c.save()
    overlay = PdfReader(io.BytesIO(overlay_buf.getvalue())) if n_overlay else None

    writer = PdfWriter()
    used = set()
    for index, ov, new_box in plan:
        if index is None:
            writer.addpage(overlay.pages[ov])
            continue
        page = base.pages[index]
        if index in used:  # The same PDF page shown twice
            page = PdfReader(io.BytesIO(base_data)).pages[index]
        used.add(index)
        if ov is not None:
            if new_box is not None:
                # Make room for handwriting beside the page
                from pdfrw import PdfArray
                media = [float(v) for v in page.inheritable.MediaBox]
                page.MediaBox = PdfArray([min(media[0], new_box[0]), min(media[1], new_box[1]),
                                          max(media[2], new_box[2]), max(media[3], new_box[3])])
                page.CropBox = PdfArray(new_box)
                x0, y0 = new_box[:2]
            else:
                x0, y0 = (float(v) for v in page.inheritable.MediaBox[:2])
            merge = PageMerge(page)
            merge.add(overlay.pages[ov])
            merge[-1].x, merge[-1].y = x0, y0
            merge.render()
        writer.addpage(page)

    out = io.BytesIO()
    writer.write(out)
    out.seek(0)
    if progress_cb:
        progress_cb(100)
    return out

"""Tests of the reader for the tablet's .template format, using small
templates written for these tests."""

import io
import json

import pytest
from reportlab.pdfgen import canvas

from rmdrive import template_format as tf


@pytest.mark.parametrize('formula, expected', [
    ('1 + 2 * 3', 7),
    ('(1 + 2) * 3', 9),
    ('-a + 10', 6),
    ('templateWidth / 2 - templateHeight / 2', -234),
    ('templateWidth > 1000 ? 270 : 257', 270),
    ('templateWidth < 1000 || templateHeight < 1000 ? 1 : 2', 2),
    ('a > 3 && a < 5 ? a : 0', 4),
    ('7 % 4', 3),
    ('1 / 0', 0),
])
def test_formulas(formula, expected):
    env = {'a': 4.0, 'templateWidth': 1404.0, 'templateHeight': 1872.0}
    assert tf.evaluate(formula, env) == pytest.approx(expected)


@pytest.mark.parametrize('formula', ['a +', '__import__("os")', 'nope + 1', '1 ; 2'])
def test_bad_formulas_are_rejected(formula):
    with pytest.raises(tf.TemplateError):
        tf.evaluate(formula, {'a': 1.0})


class RecordingCanvas:
    """Records the lines and text a template draws."""

    def __init__(self):
        self.lines, self.texts, self.fills = [], [], 0
        self._path = None

    def beginPath(self):
        rec = self

        class Path:
            def __init__(self):
                self.points = []

            def moveTo(self, x, y):
                self.points.append(('M', x, y))

            def lineTo(self, x, y):
                self.points.append(('L', x, y))

            def curveTo(self, *a):
                self.points.append(('C',) + a)

            def close(self):
                self.points.append(('Z',))

            def rect(self, *a):
                pass
        return Path()

    def drawPath(self, path, stroke=1, fill=0):
        self.fills += fill
        pts = path.points
        for a, b in zip(pts, pts[1:]):
            if b[0] == 'L':
                self.lines.append((round(a[-2], 1), round(a[-1], 1), round(b[1], 1), round(b[2], 1)))

    def drawString(self, x, y, text):
        self.texts.append(text)

    def __getattr__(self, name):  # setFont, translate, saveState, ...
        return lambda *a, **k: None


def draw(template, height=1872):
    c = RecordingCanvas()
    tf.draw(c, template, 1404, 1872, height, alpha=1.0)
    return c


def test_lines_repeat_down_from_an_offset():
    template = {'constants': [{'offsetY': 'templateWidth > 1000 ? 100 : 50'}], 'items': [{
        'type': 'group',
        'boundingBox': {'x': 0, 'y': 'offsetY', 'width': 'templateWidth', 'height': 80},
        'repeat': {'rows': 'down'},
        'children': [{'type': 'path', 'data': ['M', 0, 0, 'L', 'parentWidth', 0]}]}]}
    ys = sorted({line[1] for line in draw(template).lines})
    assert ys[:3] == [100, 180, 260]
    assert ys[-1] <= 1872 and ys[-1] > 1872 - 80
    # Long notebook pages get more lines
    assert len(draw(template, height=4000).lines) > len(ys)


def test_infinite_and_counted_repeats():
    grid = {'items': [{
        'type': 'group', 'boundingBox': {'x': 30, 'y': 0, 'width': 100, 'height': 'templateHeight'},
        'repeat': {'columns': 'infinite'},
        'children': [{'type': 'path', 'data': ['M', 0, 0, 'L', 0, 'parentHeight']}]}]}
    xs = sorted({line[0] for line in draw(grid).lines})
    assert xs[0] == 30 - 100 and 30 in xs and xs[-1] >= 1404 - 100
    counted = {'constants': [{'n': 3}], 'items': [{
        'type': 'group', 'boundingBox': {'x': 0, 'y': 0, 'width': 10, 'height': 10},
        'repeat': {'rows': 'n', 'columns': 2},
        'children': [{'type': 'path', 'data': ['M', 0, 0, 'L', 1, 0]}]}]}
    assert len(draw(counted).lines) == 6


def test_text_curves_and_colours():
    template = {'items': [
        {'type': 'text', 'text': 'Monday', 'fontSize': 24,
         'position': {'x': 'templateWidth / 2 - textWidth / 2', 'y': 100}},
        {'type': 'path', 'fillColor': '#000000', 'data': ['M', 0, 0, 'C', 1, 1, 2, 2, 3, 3, 'Z']},
        {'type': 'path', 'strokeColor': '#00000000', 'data': ['M', 0, 0, 'L', 5, 5]},
    ]}
    c = draw(template)
    assert c.texts == ['Monday']
    assert c.fills == 1
    assert c.lines == []  # The transparent line isn't drawn


def test_endless_repeats_are_stopped():
    template = {'items': [{
        'type': 'group', 'boundingBox': {'x': 0, 'y': 0, 'width': 1, 'height': 1},
        'repeat': {'rows': 'infinite', 'columns': 'infinite'},
        'children': [{'type': 'path', 'data': ['M', 0, 0, 'L', 1, 0]}]}]}
    with pytest.raises(tf.TemplateError):
        draw(template)


def test_template_files_are_found_and_drawn(tmp_path, monkeypatch):
    """A .template file in the templates folder is used for pages that name it."""
    from rmdrive import render
    pymupdf = pytest.importorskip('pymupdf')
    monkeypatch.setenv('XDG_DATA_HOME', str(tmp_path))
    folder = tmp_path / 'rmdrive' / 'templates'
    folder.mkdir(parents=True)
    (folder / 'My stripes.template').write_text(json.dumps({'items': [{
        'type': 'group', 'boundingBox': {'x': 0, 'y': 0, 'width': 'templateWidth', 'height': 20},
        'repeat': {'rows': 'down'},
        'children': [{'type': 'path', 'fillColor': '#000000', 'strokeColor': '#00000000',
                      'data': ['M', 0, 0, 'L', 'parentWidth', 0, 'L', 'parentWidth', 10,
                               'L', 0, 10, 'Z']}]}]}))
    files = {'doc.content': json.dumps({'cPages': {'pages': [
        {'id': 'p', 'template': {'value': 'My stripes'}}]}}).encode()}
    pdf = render.render('doc', files, template_alpha=1.0).getvalue()
    pix = pymupdf.open(stream=pdf, filetype='pdf')[0].get_pixmap(dpi=226)
    column = [pix.samples[(y * pix.width + 700) * pix.n] for y in range(0, 100)]
    dark = [v < 128 for v in column]
    # Stripes 10 pixels tall every 20 pixels
    assert dark[2] and dark[8] and not dark[12] and not dark[18] and dark[22]

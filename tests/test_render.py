import io
import json
import struct

import pytest
from pdfrw import PdfReader
from reportlab.pdfgen import canvas

from rmdrive import render
from rmdrive.render import SCREEN_WIDTH

from .v6pages import glyph, line, page

DOC = 'doc'


def make_pdf(n_pages=2, size=(595, 842)):
    buf = io.BytesIO()
    c = canvas.Canvas(buf, pagesize=size)
    for i in range(n_pages):
        c.drawString(72, size[1] - 72, f'Base page {i + 1}')
        c.showPage()
    c.save()
    return buf.getvalue()


def v5_page(points):
    header = b'reMarkable .lines file, version=5          '
    data = header + struct.pack('<I', 1) + struct.pack('<I', 1)
    data += struct.pack('<IIIfII', 4, 0, 0, 2.0, 0, len(points))
    for x, y in points:
        data += struct.pack('<ffffff', x, y, 1, 0, 2, 0.5)
    return data


def pages_of(pdf_bytes):
    return PdfReader(io.BytesIO(pdf_bytes)).pages


def test_read_old_and_new_formats():
    new = render.read_page(page([line([(0, 0), (10, 10)])]))
    old = render.read_page(v5_page([(702, 0), (712, 10)]))
    assert [(p.x, p.y) for p in new.strokes[0].points] == [(0, 0), (10, 10)]
    # Old pages measure x from the left edge; both are converted to the centre
    assert [(p.x, p.y) for p in old.strokes[0].points] == [(0, 0), (10, 10)]


def test_notebook():
    content = {'cPages': {'pages': [{'id': 'p1'}, {'id': 'gone', 'deleted': {'value': 1}},
                                    {'id': 'p2'}]}}
    files = {
        f'{DOC}.content': json.dumps(content).encode(),
        f'{DOC}/p1.rm': page([line([(-300, 200), (0, 400), (300, 200)])], text='Typed'),
        f'{DOC}/p2.rm': v5_page([(100, 100), (500, 500)]),
        f'{DOC}/gone.rm': page([line([(0, 0), (1, 1)])]),
    }
    out = render.render(DOC, files).getvalue()
    pages = pages_of(out)
    assert len(pages) == 2
    width = float(pages[0].MediaBox[2])
    assert width == pytest.approx(SCREEN_WIDTH * render.NOTEBOOK_SCALE)


def test_tall_notebook_page_grows():
    files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [{'id': 'p'}]}}).encode(),
             f'{DOC}/p.rm': page([line([(0, 100), (0, 4000)])])}
    page_h = float(pages_of(render.render(DOC, files).getvalue())[0].MediaBox[3])
    assert page_h > 4000 * render.NOTEBOOK_SCALE


def test_pdf_with_annotations_and_inserted_page():
    base = make_pdf(2)
    content = {'cPages': {'pages': [
        {'id': 'a', 'redir': {'value': 0}},
        {'id': 'blank'},                       # Page inserted on the tablet
        {'id': 'b', 'redir': {'value': 1}},
    ]}}
    files = {
        f'{DOC}.content': json.dumps(content).encode(),
        f'{DOC}.pdf': base,
        f'{DOC}/a.rm': page([line([(-200, 300), (200, 300)]), glyph([(-300, 100, 300, 40)])]),
    }
    out = render.render(DOC, files).getvalue()
    pages = pages_of(out)
    assert len(pages) == 3
    # PDF pages keep their size; the inserted page is notebook-sized
    assert float(pages[0].MediaBox[2]) == 595
    assert float(pages[1].MediaBox[2]) == pytest.approx(SCREEN_WIDTH * render.NOTEBOOK_SCALE)
    assert float(pages[2].MediaBox[2]) == 595


def test_pdf_without_annotations_is_unchanged():
    base = make_pdf(1)
    files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [
        {'id': 'a', 'redir': {'value': 0}}]}}).encode(), f'{DOC}.pdf': base}
    assert render.render(DOC, files).getvalue() == base


def test_old_style_content_pages_list():
    base = make_pdf(2)
    files = {f'{DOC}.content': json.dumps({'pages': ['a', 'b']}).encode(),
             f'{DOC}.pdf': base,
             f'{DOC}/b.rm': page([line([(0, 100), (50, 150)])])}
    assert len(pages_of(render.render(DOC, files).getvalue())) == 2


def test_every_tool_renders():
    from rmscene import scene_items as si
    lines = [line([(-600 + 60 * i, 100), (-600 + 60 * i, 600)], tool=tool,
                  color=si.PenColor.BLUE)
             for i, tool in enumerate(si.Pen)]
    files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [{'id': 'p'}]}}).encode(),
             f'{DOC}/p.rm': page(lines)}
    assert render.render(DOC, files).getvalue().startswith(b'%PDF')


def test_unreadable_page_is_skipped():
    base = make_pdf(1)
    files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [
        {'id': 'a', 'redir': {'value': 0}}]}}).encode(),
        f'{DOC}.pdf': base,
        f'{DOC}/a.rm': b'reMarkable .lines file, version=6          garbage'}
    assert render.render(DOC, files).getvalue() == base


def test_pdf_annotations_use_screen_resolution(monkeypatch):
    """A stroke 226 px from the top of the page is one inch (72 pt) down,
    whatever the page size."""
    drawn = []
    original = render._draw_page

    def spy(c, content, page_w, page_h, scale, *args, **kw):
        drawn.append((page_w, page_h, scale))
        return original(c, content, page_w, page_h, scale, *args, **kw)
    monkeypatch.setattr(render, '_draw_page', spy)
    for size in ((595, 842), (842, 595)):
        base = make_pdf(1, size=size)
        files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [
            {'id': 'a', 'redir': {'value': 0}}]}}).encode(), f'{DOC}.pdf': base,
            f'{DOC}/a.rm': page([line([(0, 226), (10, 236)])])}
        render.render(DOC, files)
    assert [d[2] for d in drawn] == [pytest.approx(72 / 226)] * 2
    assert [d[:2] for d in drawn] == [(595, 842), (842, 595)]


def test_diagnose(tmp_path, capsys):
    import zipfile
    from rmdrive import diagnose
    path = tmp_path / 'doc.zip'
    with zipfile.ZipFile(path, 'w') as zf:
        zf.writestr(f'{DOC}.content', json.dumps({'orientation': 'landscape', 'cPages': {
            'pages': [{'id': 'a', 'redir': {'value': 0}}]}}))
        zf.writestr(f'{DOC}.pdf', make_pdf(1, size=(842, 595)))
        zf.writestr(f'{DOC}/a.rm', page([line([(-900, 100), (900, 300)])]))
    diagnose.main(str(path))
    out = capsys.readouterr().out
    assert "orientation: 'landscape'" in out
    assert 'box [0, 0, 842, 595]' in out
    assert 'x -900..900, y 100..300' in out


def test_empty_notebook_is_one_blank_page():
    files = {f'{DOC}.content': b'{}'}
    assert len(pages_of(render.render(DOC, files).getvalue())) == 1


# Templates ------------------------------------------------------------------------

@pytest.mark.parametrize('name, expected', [
    ('P Lines small', ('lines', 'small', False)),
    ('P Lines medium', ('lines', 'medium', False)),
    ('LS Grid large', ('grid', 'large', False)),
    ('P Grid margin med', ('grid', 'medium', True)),
    ('P Dots S', ('dots', 'small', False)),
    ('P Checklist', ('checklist', 'medium', False)),
    ('Lined margin', ('lines', 'medium', True)),
    ('Blank', None),
    ('P Calendar Month', None),
    ('', None),
])
def test_template_names(name, expected):
    from rmdrive import templates
    assert templates.describe(name) == expected


def test_page_templates_from_content_and_pagedata():
    from rmdrive import templates
    new = {f'{DOC}.content': json.dumps({'cPages': {'pages': [
        {'id': 'a', 'template': {'timestamp': '1:1', 'value': 'P Grid small'}},
        {'id': 'b'}]}}).encode()}
    assert templates.page_templates(DOC, new) == {'a': 'P Grid small'}
    old = {f'{DOC}.content': json.dumps({'pages': ['a', 'b']}).encode(),
           f'{DOC}.pagedata': b'P Lines small\nBlank\n'}
    assert templates.page_templates(DOC, old) == {'a': 'P Lines small', 'b': 'Blank'}


def _notebook(template, rm=True):
    content = {'cPages': {'pages': [{'id': 'p', 'template': {'value': template}}]}}
    files = {f'{DOC}.content': json.dumps(content).encode()}
    if rm:
        files[f'{DOC}/p.rm'] = page([line([(0, 300), (200, 400)])])
    return files


def _page_ink(pdf_bytes):
    """How much of the page is not white (0 to 1)."""
    pymupdf = pytest.importorskip('pymupdf')
    pix = pymupdf.open(stream=pdf_bytes, filetype='pdf')[0].get_pixmap(dpi=40)
    samples = pix.samples
    dark = sum(1 for i in range(0, len(samples), pix.n) if samples[i] < 250)
    return dark / (pix.width * pix.height)


def test_templates_are_drawn_on_notebook_pages(tmp_path, monkeypatch):
    monkeypatch.setenv('XDG_DATA_HOME', str(tmp_path))  # No template files
    blank = _page_ink(render.render(DOC, _notebook('Blank')).getvalue())
    lined = _page_ink(render.render(DOC, _notebook('P Lines small')).getvalue())
    hidden = _page_ink(render.render(DOC, _notebook('P Lines small'), template_alpha=0)
                       .getvalue())
    unknown = _page_ink(render.render(DOC, _notebook('P Calendar')).getvalue())
    assert lined > blank * 3
    assert hidden == pytest.approx(blank)
    assert unknown == pytest.approx(blank)
    # A page with a template but no handwriting still gets its template
    assert _page_ink(render.render(DOC, _notebook('P Grid small', rm=False)).getvalue()) > 0.01


def test_template_files_are_used_when_available(tmp_path, monkeypatch):
    monkeypatch.setenv('XDG_DATA_HOME', str(tmp_path))
    folder = tmp_path / 'rmdrive' / 'templates'
    folder.mkdir(parents=True)
    (folder / 'P Calendar.svg').write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="1404" height="1872">'
        '<rect x="0" y="0" width="1404" height="1872" fill="black"/></svg>')
    ink = _page_ink(render.render(DOC, _notebook('P Calendar')).getvalue())
    assert ink > 0.9  # The black file, faded to grey, covers the page


def test_templates_are_not_drawn_over_pdf_pages(tmp_path, monkeypatch):
    monkeypatch.setenv('XDG_DATA_HOME', str(tmp_path))
    base = make_pdf(1)
    content = {'cPages': {'pages': [{'id': 'a', 'redir': {'value': 0},
                                     'template': {'value': 'P Grid small'}}]}}
    files = {f'{DOC}.content': json.dumps(content).encode(), f'{DOC}.pdf': base,
             f'{DOC}/a.rm': page([line([(0, 300), (10, 310)])])}
    assert _page_ink(render.render(DOC, files).getvalue()) < 0.05


def test_highlighter_stays_under_ink():
    """A highlighter drawn after a pen stroke must not wash the ink out."""
    pymupdf = pytest.importorskip('pymupdf')
    from rmscene import scene_items as si

    def stroke(points, tool, color, width):
        return si.Line(color=color, tool=tool, thickness_scale=2.0, starting_length=0.0,
                       points=[si.Point(x, y, 10, 0, width, 120) for x, y in points])

    ink = stroke([(0, 100), (0, 700)], si.Pen.FINELINER_2, si.PenColor.BLACK, 8)
    marker = stroke([(-300, 400), (300, 400)], si.Pen.HIGHLIGHTER_2, si.PenColor.YELLOW, 200)
    files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [{'id': 'p'}]}}).encode(),
             f'{DOC}/p.rm': page([ink, marker])}  # Highlighter drawn last
    pdf = render.render(DOC, files).getvalue()
    pix = pymupdf.open(stream=pdf, filetype='pdf')[0].get_pixmap(dpi=226)
    centre = SCREEN_WIDTH // 2

    def pixel(x, y):
        i = (y * pix.width + x) * pix.n
        return tuple(pix.samples[i:i + 3])

    assert max(pixel(centre, 400)) < 80          # Ink under the highlighter: still dark
    assert pixel(centre + 150, 400)[2] < 200     # Highlighted paper: yellow
    assert min(pixel(centre + 150, 400)[:2]) > 200


def test_highlighters_on_pdf_keep_text_readable():
    """On PDF pages, a highlighter tints the printed text rather than hiding it."""
    pymupdf = pytest.importorskip('pymupdf')
    from rmscene import scene_items as si
    buf = io.BytesIO()
    c = canvas.Canvas(buf, pagesize=(595, 842))
    c.rect(0, 842 - 130, 595, 20, stroke=0, fill=1)  # A black bar, like a line of text
    c.save()
    marker = si.Line(color=si.PenColor.YELLOW, tool=si.Pen.HIGHLIGHTER_2,
                     thickness_scale=2.0, starting_length=0.0,
                     points=[si.Point(x, 380, 10, 0, 200, 120) for x in (-300, 300)])
    files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [
        {'id': 'a', 'redir': {'value': 0}}]}}).encode(),
        f'{DOC}.pdf': buf.getvalue(), f'{DOC}/a.rm': page([marker])}
    pdf = render.render(DOC, files).getvalue()
    pix = pymupdf.open(stream=pdf, filetype='pdf')[0].get_pixmap(dpi=72)
    i = (int(842 - 120) * 0 + 120 * pix.width + 297) * pix.n
    assert max(pix.samples[i:i + 3]) < 80   # The "text" under the highlighter is still dark


def test_lined_heading_is_not_plain_lines(tmp_path, monkeypatch):
    """'P Lined heading' has a short heading line, with ruled lines only below."""
    pymupdf = pytest.importorskip('pymupdf')
    monkeypatch.setenv('XDG_DATA_HOME', str(tmp_path))  # No template files
    files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [
        {'id': 'p', 'template': {'value': 'P Lined heading'}}]}}).encode()}
    pix = pymupdf.open(stream=render.render(DOC, files, template_alpha=1.0).getvalue(),
                       filetype='pdf')[0].get_pixmap(dpi=226)

    def dark(x, y):
        return pix.samples[(y * pix.width + x) * pix.n] < 200

    def row_has_line(y, x):
        return any(dark(x, yy) for yy in (y - 1, y, y + 1))

    assert row_has_line(187, 700) and not row_has_line(187, 100)  # Short heading line
    assert row_has_line(287, 100) and row_has_line(287, 700)      # Full ruled lines
    assert not row_has_line(177, 700)  # Not the plain "Lines medium" layout


def test_drawing_anchored_to_the_end_of_the_text():
    """The tablet places drawings anchored to the end of the typed text where
    the last paragraph starts (measured against the reMarkable app)."""
    from rmscene.tagged_block_common import CrdtId
    end = CrdtId(0, render.TEXT_END_ANCHOR)
    data = page([line([(0, 0), (10, 10)])], text='Title\nBody\n', anchor=(end, -400.0))
    content = render.read_page(data)
    # Paragraphs "Title", "Body" and "" start at 146, 216 and 286
    first = content.strokes[0].points[0]
    assert (first.x, first.y) == (-400.0, 286.0)
    # Without text, such drawings start where text would
    content = render.read_page(page([line([(0, 0), (10, 10)])], anchor=(end, -400.0)))
    assert content.strokes[0].points[0].y == 234 + render.TEXT_TOP_Y


def test_typed_text_fonts():
    from rmscene import scene_items as si
    heading = render.read_page(page(text='Title', style=si.ParagraphStyle.HEADING)).text[0]
    plain = render.read_page(page(text='Words')).text[0]
    assert (heading.font, heading.size) == ('serif', 68)
    assert (plain.font, plain.size) == ('sans', 30)
    for kind in ('serif', 'sans', 'sans-bold'):
        assert render.pdf_font(kind).startswith('rmdrive-')   # The shipped fonts load
    # Typed text ends up in the PDF in those fonts
    files = {f'{DOC}.content': json.dumps({'cPages': {'pages': [{'id': 'p'}]}}).encode(),
             f'{DOC}/p.rm': page(text='Title', style=si.ParagraphStyle.HEADING)}
    import fitz
    fonts = {f[3] for f in fitz.open(stream=render.render(DOC, files).getvalue(), filetype='pdf')[0].get_fonts()}
    assert any('EBGaramond' in f for f in fonts)

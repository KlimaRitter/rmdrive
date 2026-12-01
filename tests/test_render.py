import io
import json
import struct

import pytest
from pdfrw import PdfReader
from reportlab.pdfgen import canvas

from rmfuse import render
from rmfuse.render import SCREEN_WIDTH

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

    def spy(c, content, page_w, page_h, scale):
        drawn.append((page_w, page_h, scale))
        return original(c, content, page_w, page_h, scale)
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
    from rmfuse import diagnose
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

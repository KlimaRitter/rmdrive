"""Render the same documents with the Python renderer and the Rust one, and
compare the pages pixel by pixel.  Needs PyMuPDF and rM Drive's dependencies.

    python rust/tests/compare_render.py [path/to/rmdrive]
"""
import json, os, subprocess, sys, tempfile, time, zipfile

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..')
sys.path.insert(0, ROOT)
import fitz
import numpy as np
from rmscene import scene_items as si
from rmdrive import render
from tests.test_render import make_pdf, v5_page
from tests.v6pages import glyph, line, page

BIN = sys.argv[1] if len(sys.argv) > 1 else os.path.join(ROOT, 'rust', 'target', 'release', 'rmdrive')
D = 'doc'
P = si.Pen


def pen(tool, color, pts, th=2.0):
    return line(pts, tool=tool, color=color, thickness=th)


wave = [(-500 + i * 10, 300 + 80 * ((i % 10) - 5) / 5) for i in range(100)]
tools = [(P.BALLPOINT_2, si.PenColor.BLACK, 2.0), (P.FINELINER_2, si.PenColor.BLUE, 2.0),
         (P.MARKER_2, si.PenColor.RED, 2.0), (P.PENCIL_2, si.PenColor.GRAY, 2.0),
         (P.MECHANICAL_PENCIL_2, si.PenColor.BLACK, 1.0), (P.PAINTBRUSH_2, si.PenColor.GREEN, 2.0),
         (P.CALIGRAPHY, si.PenColor.BLACK, 2.0), (P.HIGHLIGHTER_2, si.PenColor.YELLOW, 2.0),
         (P.SHADER, si.PenColor.GRAY, 2.0), (P.FINELINER_2, si.PenColor.HIGHLIGHT, 3.0)]
all_tools = [pen(t, c, [(x - 600 + k * 120, 100 + y) for x, y in [(0, 0), (30, 200), (60, 50), (100, 400)]], th)
             for k, (t, c, th) in enumerate(tools)]
DOCS = {
    'notebook': ({'cPages': {'pages': [{'id': 'p1'}, {'id': 'p2'},
                                       {'id': 'p3', 'template': {'value': 'P Lines medium'}}]}},
                 {'p1.rm': page([pen(P.FINELINER_2, si.PenColor.BLACK, wave)] + all_tools,
                                text='Hello typed text\nSecond line'),
                  'p2.rm': v5_page([(100, 100), (500, 500), (900, 200)]),
                  'p3.rm': page([pen(P.BALLPOINT_2, si.PenColor.BLACK, [(0, 100), (0, 4000)])])}, None),
    'pdf': ({'cPages': {'pages': [{'id': 'a', 'redir': {'value': 0}}, {'id': 'blank'},
                                  {'id': 'b', 'redir': {'value': 1}}]}},
            {'a.rm': page([pen(P.FINELINER_2, si.PenColor.RED, wave), glyph([(-400, 0, 300, 40)])]),
             'blank.rm': page([pen(P.BALLPOINT_2, si.PenColor.BLUE, wave)]),
             'b.rm': page([pen(P.HIGHLIGHTER_2, si.PenColor.YELLOW, [(-600, 2000), (600, 2100)], 6)])},
            make_pdf(2)),
    'landscape': ({'cPages': {'pages': [{'id': 'a', 'redir': {'value': 0}}]}},
                  {'a.rm': page([pen(P.FINELINER_2, si.PenColor.BLACK, wave)])}, make_pdf(1, (842, 595))),
}


def pixels(pdf_page):
    pix = pdf_page.get_pixmap(dpi=60)
    return np.frombuffer(pix.samples, np.uint8).reshape(pix.h, pix.w, pix.n)[..., :3].astype(int)


def main():
    work = tempfile.mkdtemp()
    failed = False
    for name, (content, pages, pdf) in DOCS.items():
        files = {f'{D}.content': json.dumps(content).encode(),
                 f'{D}.metadata': json.dumps({'visibleName': name, 'type': 'DocumentType'}).encode()}
        files.update({f'{D}/{k}': v for k, v in pages.items()})
        if pdf:
            files[f'{D}.pdf'] = pdf
        zpath = os.path.join(work, f'{name}.zip')
        with zipfile.ZipFile(zpath, 'w') as z:
            for k, v in files.items():
                z.writestr(k, v)
        t = time.time()
        py = render.render(D, files).getvalue()
        py_ms = (time.time() - t) * 1000
        out = os.path.join(work, f'{name}.pdf')
        t = time.time()
        subprocess.run([BIN, '--render-zip', zpath, out], check=True, capture_output=True)
        rs_ms = (time.time() - t) * 1000
        a, b = fitz.open(stream=py), fitz.open(out)
        worst = 0.0
        if len(a) != len(b):
            print(f'FAIL {name}: {len(a)} pages vs {len(b)}')
            failed = True
            continue
        for pa, pb in zip(a, b):
            A, B = pixels(pa), pixels(pb)
            if A.shape != B.shape or pa.get_text() != pb.get_text():
                worst = 100.0
                break
            worst = max(worst, (np.abs(A - B).max(axis=2) > 32).mean() * 100)
        ok = worst < 0.5
        failed |= not ok
        print(f'{"ok  " if ok else "FAIL"} {name}: {len(a)} pages, {worst:.2f}% pixels differ '
              f'(python {py_ms:.0f} ms, rust {rs_ms:.0f} ms incl. start)')
    sys.exit(1 if failed else 0)


if __name__ == '__main__':
    main()

"""Serve tests/fakecloud.FakeCloud (the Python test double) over HTTP, so the
Rust client can be tested against it: see e2e.sh."""
import json, os, sys, threading
port = int(sys.argv[1])
os.environ['RMDRIVE_AUTH_HOST'] = f'http://127.0.0.1:{port}'
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '..'))
import httpx
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from tests.fakecloud import FakeCloud
from tests.v6pages import line, page
from tests.test_render import make_pdf

cloud = FakeCloud()
cloud.device_tokens.add('device-test')
lock = threading.Lock()
folder = cloud.add_folder('Projects')
cloud.add_pdf('Paper', make_pdf(2), parent=folder)
cloud.add_pdf('Report/2024', make_pdf(1))
nb = cloud.add_item('Sketch', 'DocumentType', '', {
    '{ID}.content': json.dumps({'fileType': 'notebook', 'cPages': {'pages': [{'id': 'p1'}]}}).encode(),
    '{ID}/p1.rm': page([line([(-300, 200), (0, 400), (300, 200)])], text='Hello from Rust'),
})
cloud.add_pdf('Paper', make_pdf(1))  # duplicate name in root

class H(BaseHTTPRequestHandler):
    def handle_one(self):
        n = int(self.headers.get('content-length') or 0)
        body = self.rfile.read(n) if n else b''
        url = f'http://127.0.0.1:{port}{self.path}'
        if self.path.startswith('/sync/'):
            url = f'https://sync.test{self.path}'
        req = httpx.Request(self.command, url, headers=dict(self.headers), content=body)
        with lock:
            resp = cloud.handler(req)
        data = resp.content
        self.send_response(resp.status_code)
        for k, v in resp.headers.items():
            if k.lower() not in ('content-length', 'transfer-encoding'):
                self.send_header(k, v)
        self.send_header('content-length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    do_GET = do_PUT = do_POST = do_DELETE = handle_one
    def log_message(self, *a):
        sys.stderr.write('%s %s\n' % (self.command, self.path))

if __name__ == '__main__':
    srv = ThreadingHTTPServer(('127.0.0.1', port), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    # Dump the cloud state on demand
    import signal, time
    def dump(*_):
        with lock:
            t = cloud.tree()
        out = {i: {'meta': m, 'files': sorted(c)} for i, (m, c) in t.items()}
        open(os.environ.get('STATE_FILE', 'state.json'), 'w').write(json.dumps(out, indent=1))
    signal.signal(signal.SIGUSR1, dump)
    while True:
        time.sleep(1)

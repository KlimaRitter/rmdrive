"""An imitation of the reMarkable Cloud for e2e.sh, using only Python's
standard library.  It speaks the same HTTP as the real cloud (device and
user tokens, the sync v3/v4 root, content-addressed blobs and their index
files), keeps everything in memory, and starts with a few documents.

    python3 tests/fake_cloud.py PORT

Send it SIGUSR1 to write the cloud's contents to $STATE_FILE as JSON."""

import base64, hashlib, json, os, signal, sys, threading, time, uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SCHEMA = 3
DOC_ENTRY_TYPE, FILE_ENTRY_TYPE = '80000000', '0'

# A v6 notebook page with one line and the typed text "Hello from Rust",
# as written by the tablet's software 3.x
SKETCH_PAGE = base64.b64decode(
    'cmVNYXJrYWJsZSAubGluZXMgZmlsZSwgdmVyc2lvbj02ICAgICAgICAgIBkAAAAAAQEJAQwT'
    'AAAAEKn/+n7c2NRCo1s49uZR3l4BAAUAAAAAAQEAHwEBIQEUAAAAAAABChQBAAAAJAAAAAA0'
    'EAAAAEQBAAAAEAAAAAABAQEfAAsvAAAxAUwDAAAAHwABbQAAAAABAQcfAAAsSwAAABwvAAAA'
    'HCoAAAABDCQAAAAvARA/AABPAABUAAAAAGwRAAAADwFIZWxsbyBmcm9tIFJ1c3QsEgAAABwN'
    'AAAAAQAAHwEPLAIAAAARATwQAAAAAAAAAABAfcAAAAAAAEBtQEQAAGpEHAAAAAABAQIfAAEs'
    'CgAAAB8AACwCAAAAAAE8BQAAAB8AACEBIwAAAAABAQIfAAssEQAAAB8ADCwJAAAABwFMYXll'
    'ciAxPAUAAAAfAAAhARoAAAAAAQEEHwABLwANPwAATwAAVAAAAABsBAAAAAIvAAthAAAAAAIC'
    'BR8ACy8BZD8AAE8AAFQAAAAAbEsAAAADFBEAAAAkAAAAADgAAAAAAAAAQEQAAAAAXCoAAAAA'
    'AJbDAABIQwoACAAAZAAAAAAAAMhDCgAIAABkAACWQwAASEMKAAgAAGRvAAE='
)


def make_pdf(n_pages):
    """A small, valid PDF with n_pages A4 pages, each saying its number."""
    objs = [b'<< /Type /Catalog /Pages 2 0 R >>', None,
            b'<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>']
    kids = []
    for i in range(n_pages):
        text = b'BT /F1 12 Tf 72 770 Td (Base page %d) Tj ET' % (i + 1)
        objs.append(b'<< /Length %d >>\nstream\n%s\nendstream' % (len(text), text))
        objs.append(b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] '
                    b'/Resources << /Font << /F1 3 0 R >> >> /Contents %d 0 R >>' % len(objs))
        kids.append(b'%d 0 R' % len(objs))
    objs[1] = b'<< /Type /Pages /Kids [%s] /Count %d >>' % (b' '.join(kids), n_pages)
    out, offsets = bytearray(b'%PDF-1.4\n'), []
    for n, obj in enumerate(objs, 1):
        offsets.append(len(out))
        out += b'%d 0 obj\n%s\nendobj\n' % (n, obj)
    xref = len(out)
    out += b'xref\n0 %d\n0000000000 65535 f \n' % (len(objs) + 1)
    out += b''.join(b'%010d 00000 n \n' % o for o in offsets)
    out += b'trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n' % (len(objs) + 1, xref)
    return bytes(out)


_CRC_TABLE = []
for _n in range(256):
    _c = _n
    for _ in range(8):
        _c = (_c >> 1) ^ 0x82F63B78 if _c & 1 else _c >> 1
    _CRC_TABLE.append(_c)


def crc32c(data):
    crc = 0xFFFFFFFF
    for b in data:
        crc = _CRC_TABLE[(crc ^ b) & 0xFF] ^ (crc >> 8)
    return crc ^ 0xFFFFFFFF


# Index files: "3" (or "4" and a summary line), then hash:type:id:subfiles:size

def parse_index(data):
    lines = data.decode().splitlines()
    schema, body = int(lines[0]), lines[1:]
    if schema == 4 and body and body[0].startswith('0:'):
        body = body[1:]
    entries = []
    for line in filter(str.strip, body):
        hash_, type_, id_, subfiles, size = line.split(':')
        entries.append((hash_, type_, id_, int(subfiles), int(size)))
    return schema, entries


def format_index(entries):
    lines = [str(SCHEMA)] + [':'.join(map(str, e)) for e in sorted(entries, key=lambda e: e[2])]
    return ('\n'.join(lines) + '\n').encode()


def index_hash(entries):
    hasher = hashlib.sha256()
    for entry in sorted(entries, key=lambda e: e[2]):
        hasher.update(bytes.fromhex(entry[0]))
    return hasher.hexdigest()


def make_jwt(lifetime=3600):
    def enc(obj):
        return base64.urlsafe_b64encode(json.dumps(obj).encode()).rstrip(b'=').decode()
    return f'{enc({"alg": "none"})}.{enc({"exp": time.time() + lifetime})}.sig'


class FakeCloud:

    def __init__(self):
        self.blobs = {}
        self.blob_names = {}
        self.generation = 1
        self.root_hash = ''
        self.device_tokens = {'device-test'}
        self.user_tokens = set()
        self.set_root([])

    def put(self, data):
        hash_ = hashlib.sha256(data).hexdigest()
        self.blobs[hash_] = data
        return hash_

    def root_entries(self):
        return parse_index(self.blobs[self.root_hash])[1] if self.root_hash else []

    def set_root(self, entries):
        self.root_hash = index_hash(entries)
        self.blobs[self.root_hash] = format_index(entries)
        self.blob_names[self.root_hash] = 'root.docSchema'
        self.generation += 1

    def add_item(self, name, type_, parent='', files=()):
        id_ = str(uuid.uuid4())
        metadata = {'visibleName': name, 'type': type_, 'parent': parent,
                    'lastModified': '1700000000000', 'deleted': False,
                    'createdTime': str(uuid.uuid4().int)}
        contents = {f'{id_}.metadata': json.dumps(metadata).encode()}
        contents.update((fname.format(ID=id_), data) for fname, data in files)
        file_entries = [(self.put(data), FILE_ENTRY_TYPE, fname, 0, len(data))
                        for fname, data in contents.items()]
        doc_hash = index_hash(file_entries)
        self.blobs[doc_hash] = format_index(file_entries)
        self.set_root(self.root_entries() + [(doc_hash, DOC_ENTRY_TYPE, id_, len(file_entries), 0)])
        return id_

    def add_pdf(self, name, pdf, parent=''):
        return self.add_item(name, 'DocumentType', parent,
                             [('{ID}.content', b'{"fileType": "pdf"}'), ('{ID}.pdf', pdf)])

    def tree(self):
        """{id: {'meta': metadata, 'files': [names]}}, checking consistency."""
        result = {}
        for hash_, _, id_, subfiles, _ in self.root_entries():
            schema, files = parse_index(self.blobs[hash_])
            assert schema == SCHEMA and subfiles == len(files)
            for f in files:
                assert f[4] == len(self.blobs[f[0]])
            meta = json.loads(self.blobs[next(f[0] for f in files if f[2] == f'{id_}.metadata')])
            result[id_] = {'meta': meta, 'files': sorted(f[2] for f in files)}
        return result

    def handle(self, method, path, headers, body):
        """Answer one request: (status, content type, body)."""
        auth = headers.get('authorization', '').removeprefix('Bearer ')
        if path == '/token/json/2/device/new':
            request = json.loads(body)
            if request.get('code') != 'goodcode':
                return 400, None, b''
            token = 'device-' + request['deviceID']
            self.device_tokens.add(token)
            return 200, 'text/plain', token.encode()
        if path == '/token/json/2/user/new':
            if auth not in self.device_tokens:
                return 401, None, b''
            token = make_jwt()
            self.user_tokens.add(token)
            return 200, 'text/plain', token.encode()
        if auth not in self.user_tokens:
            return 401, None, b''

        if path == '/sync/v4/root' and method == 'GET':
            return 200, 'application/json', json.dumps(
                {'hash': self.root_hash, 'generation': self.generation,
                 'schemaVersion': SCHEMA}).encode()
        if path == '/sync/v3/root' and method == 'PUT':
            request = json.loads(body)
            if request['generation'] != self.generation:
                return 412, None, b''
            assert request['hash'] in self.blobs
            self.root_hash = request['hash']
            self.generation += 1
            return 200, 'application/json', json.dumps(
                {'hash': self.root_hash, 'generation': self.generation}).encode()
        if path.startswith('/sync/v3/files/'):
            hash_ = path.rsplit('/', 1)[1]
            name = headers.get('rm-filename')
            if method == 'GET':
                expected = self.blob_names.get(hash_)
                if not name or (expected and name != expected):
                    return 400, 'application/json', b'{"message": "unexpected \'rm-filename\' http header"}'
                if hash_ not in self.blobs:
                    return 404, None, b''
                return 200, 'application/octet-stream', self.blobs[hash_]
            if method == 'PUT':
                assert name
                crc = base64.b64encode(crc32c(body).to_bytes(4, 'big')).decode()
                assert headers['x-goog-hash'] == f'crc32c={crc}'
                if name.endswith('.docSchema') or name == 'roothash':
                    schema, entries = parse_index(body)
                    assert schema == SCHEMA and hash_ == index_hash(entries)
                else:
                    assert hash_ == hashlib.sha256(body).hexdigest()
                self.blobs[hash_] = body
                self.blob_names[hash_] = name
                return 200, None, b''
        return 404, None, b''


def main(port):
    cloud = FakeCloud()
    folder = cloud.add_item('Projects', 'CollectionType', '', [('{ID}.content', b'{}')])
    cloud.add_pdf('Paper', make_pdf(2), parent=folder)
    cloud.add_pdf('Report/2024', make_pdf(1))
    cloud.add_item('Sketch', 'DocumentType', '', [
        ('{ID}.content', json.dumps({'fileType': 'notebook', 'cPages': {'pages': [{'id': 'p1'}]}}).encode()),
        ('{ID}/p1.rm', SKETCH_PAGE),
    ])
    cloud.add_pdf('Paper', make_pdf(1))  # A second "Paper", in the root
    lock = threading.Lock()

    class Handler(BaseHTTPRequestHandler):
        def answer(self):
            n = int(self.headers.get('content-length') or 0)
            body = self.rfile.read(n) if n else b''
            headers = {k.lower(): v for k, v in self.headers.items()}
            with lock:
                try:
                    status, ctype, data = cloud.handle(self.command, self.path.split('?')[0], headers, body)
                except (AssertionError, KeyError, ValueError) as e:
                    sys.stderr.write(f'bad request: {e!r}\n')
                    status, ctype, data = 400, None, b''
            self.send_response(status)
            if ctype:
                self.send_header('content-type', ctype)
            self.send_header('content-length', str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        do_GET = do_PUT = do_POST = do_DELETE = answer

        def log_message(self, *args):
            sys.stderr.write(f'{self.command} {self.path}\n')

    def dump(*_):
        with lock:
            state = cloud.tree()
        with open(os.environ.get('STATE_FILE', 'state.json'), 'w') as f:
            json.dump(state, f, indent=1)
    signal.signal(signal.SIGUSR1, dump)
    ThreadingHTTPServer(('127.0.0.1', port), Handler).serve_forever()


if __name__ == '__main__':
    main(int(sys.argv[1]))

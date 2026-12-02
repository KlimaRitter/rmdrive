"""An in-memory imitation of the reMarkable Cloud sync protocol, for tests."""

import base64
import hashlib
import json
import time
import uuid

import httpx

from rmdrive.cloud import api, cache, items
from rmdrive.cloud.api import crc32c
from rmdrive.cloud.config import Config
from rmdrive.cloud.const import DEVICE_TOKEN_URL, USER_TOKEN_URL
from rmdrive.cloud.index import (Entry, doc_entry, file_entry, format_index, index_hash,
                                parse_index)

SYNC = 'https://sync.test'


def make_jwt(lifetime=3600):
    def enc(obj):
        return base64.urlsafe_b64encode(json.dumps(obj).encode()).rstrip(b'=').decode()
    return f'{enc({"alg": "none"})}.{enc({"exp": time.time() + lifetime})}.sig'


class FakeCloud:

    def __init__(self, schema=3):
        self.schema = schema
        self.blobs = {}
        self.index_hashes = set()
        self.generation = 1
        self.root_hash = ''
        self.blob_names = {}
        self.root_name = 'root.docSchema'
        self.requests = []
        self.device_tokens = set()
        self.user_tokens = set()
        self.on_put_root = None  # Hook to simulate other clients
        self.set_root([])

    # Building the cloud contents --------------------------------------------

    def put(self, data):
        hash_ = hashlib.sha256(data).hexdigest()
        self.blobs[hash_] = data
        return hash_

    def put_index(self, entries, index_id='.'):
        hash_ = index_hash(entries)
        self.blobs[hash_] = format_index(entries, self.schema, index_id)
        self.index_hashes.add(hash_)
        return hash_

    def root_entries(self):
        if not self.root_hash:
            return []
        return parse_index(self.blobs[self.root_hash])[1]

    def set_root(self, entries):
        self.root_hash = self.put_index(entries)
        self.blob_names[self.root_hash] = self.root_name
        self.generation += 1

    def add_item(self, name, type_, parent='', files=None, id_=None, **meta):
        id_ = id_ or str(uuid.uuid4())
        metadata = {'visibleName': name, 'type': type_, 'parent': parent,
                    'lastModified': '1700000000000', 'deleted': False,
                    'createdTime': str(uuid.uuid4().int)}  # Real ones differ too
        metadata.update(meta)
        contents = {f'{id_}.metadata': json.dumps(metadata).encode()}
        for fname, data in (files or {}).items():
            contents[fname.format(ID=id_)] = data
        file_entries = []
        for fname, data in contents.items():
            self.put(data)
            file_entries.append(file_entry(fname, data))
        doc_hash = self.put_index(file_entries, id_)
        entries = [e for e in self.root_entries() if e.id != id_]
        entries.append(doc_entry(id_, doc_hash, file_entries, self.schema))
        self.set_root(entries)
        return id_

    def add_folder(self, name, parent=''):
        return self.add_item(name, 'CollectionType', parent, {'{ID}.content': b'{}'})

    def add_pdf(self, name, data=b'%PDF-1.4 fake', parent='', extra=None):
        files = {'{ID}.content': json.dumps({'fileType': 'pdf'}).encode(),
                 '{ID}.pdf': data}
        files.update(extra or {})
        return self.add_item(name, 'DocumentType', parent, files)

    # Inspecting -------------------------------------------------------------

    def tree(self):
        """Return {id: (metadata, {filename: bytes})}, checking consistency."""
        result = {}
        for entry in self.root_entries():
            schema, files = parse_index(self.blobs[entry.hash])
            assert schema == self.schema
            assert entry.subfiles == len(files)
            contents = {f.id: self.blobs[f.hash] for f in files}
            for f in files:
                assert f.size == len(contents[f.id])
            metadata = json.loads(contents[f'{entry.id}.metadata'])
            result[entry.id] = (metadata, contents)
        return result

    def by_name(self, name):
        for id_, (metadata, contents) in self.tree().items():
            if metadata['visibleName'] == name:
                return id_, metadata, contents
        raise KeyError(name)

    # HTTP -------------------------------------------------------------------

    def handler(self, request):
        self.requests.append((request.method, str(request.url)))
        url = str(request.url)
        auth = request.headers.get('authorization', '')

        if url == DEVICE_TOKEN_URL:
            body = json.loads(request.content)
            if body.get('code') != 'goodcode':
                return httpx.Response(400)
            token = 'device-' + body['deviceID']
            self.device_tokens.add(token)
            return httpx.Response(200, text=token)
        if url == USER_TOKEN_URL:
            if auth.removeprefix('Bearer ') not in self.device_tokens:
                return httpx.Response(401)
            token = make_jwt()
            self.user_tokens.add(token)
            return httpx.Response(200, text=token)

        if auth.removeprefix('Bearer ') not in self.user_tokens:
            return httpx.Response(401)

        path = request.url.path
        if path == '/sync/v4/root' and request.method == 'GET':
            return httpx.Response(200, json={'hash': self.root_hash,
                                             'generation': self.generation,
                                             'schemaVersion': self.schema})
        if path == '/sync/v3/root' and request.method == 'PUT':
            if self.on_put_root:
                hook, self.on_put_root = self.on_put_root, None
                hook()
            body = json.loads(request.content)
            if body['generation'] != self.generation:
                return httpx.Response(412)
            assert body['hash'] in self.blobs
            self.root_hash = body['hash']
            self.generation += 1
            return httpx.Response(200, json={'hash': self.root_hash,
                                             'generation': self.generation})
        if path.startswith('/sync/v3/files/'):
            hash_ = path.rsplit('/', 1)[1]
            if request.method == 'GET':
                expected = self.blob_names.get(hash_)
                if not request.headers.get('rm-filename') or (
                        expected and request.headers['rm-filename'] != expected):
                    return httpx.Response(400, json={'message': "unexpected 'rm-filename' http header"})
                if hash_ not in self.blobs:
                    return httpx.Response(404)
                return httpx.Response(200, content=self.blobs[hash_])
            if request.method == 'PUT':
                data = request.content
                assert request.headers.get('rm-filename')
                crc = base64.b64encode(crc32c(data).to_bytes(4, 'big')).decode()
                assert request.headers['x-goog-hash'] == f'crc32c={crc}'
                if request.headers['rm-filename'].endswith('.docSchema') or \
                        request.headers['rm-filename'] == 'roothash':
                    schema, entries = parse_index(data)
                    assert schema == self.schema
                    assert hash_ == index_hash(entries)
                    self.index_hashes.add(hash_)
                else:
                    assert hash_ == hashlib.sha256(data).hexdigest()
                self.blobs[hash_] = data
                self.blob_names[hash_] = request.headers['rm-filename']
                return httpx.Response(200)
        return httpx.Response(404)

    def install(self, tmp_path, register=True):
        """Make the rmdrive.cloud module talk to this fake."""
        config = Config(tmp_path / 'auth.json')
        if register:
            token = 'device-test'
            self.device_tokens.add(token)
            config['devicetoken'] = token
        client = api.Client(config=config, transport=httpx.MockTransport(self.handler),
                            sync_host=SYNC)
        api.set_client(client)
        items.reset_tree()
        return client

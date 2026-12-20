"""Isolated Linux smoke test. Only the fixed test instance names are accepted."""
import contextlib
import http.client
import json
import os
from pathlib import Path
import re
import select
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

loopback = '127.0.0.1'
hosts = {'alpha.test': 3010, 'bravo.test': 3011}
seen = []
closed = []
checks = []
data = []
preview = threading.Event()
embedded = os.environ.get('RCHAT_TEST_EMBEDDED') == '1'
resuming = False


def exact(sock, length):
    result = b''
    while len(result) < length:
        block = sock.recv(length - len(result))
        if not block:
            raise EOFError
        result += block
    return result


class Hop(socketserver.BaseRequestHandler):
    def handle(self):
        client = self.request
        assert exact(client, 2) == b'\x05\x01'
        assert exact(client, 1) == b'\x00'
        client.sendall(b'\x05\x00')
        assert exact(client, 4) == b'\x05\x01\x00\x03'
        host = exact(client, exact(client, 1)[0]).decode()
        port = int.from_bytes(exact(client, 2), 'big')
        is_preview = (host, port) == ('story.example', 80)
        assert is_preview or hosts.get(host) == port
        client.sendall(b'\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00')
        request = b''
        while b'\r\n\r\n' not in request:
            request += exact(client, 1)
            assert len(request) < 16384
        assert b'proxy-authorization:' not in request.lower()
        if is_preview:
            assert request.startswith(b'GET /news HTTP/1.1\r\n')
            assert b'rchat-embed/1.0' in request
            client.sendall(b'HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n'
                           b'Connection: close\r\n\r\n<title>Local test</title>')
            print('SOCKS5 received a link preview from the embedded server')
            preview.set()
            return
        with socket.create_connection((loopback, port), 5, source_address=('127.0.0.3', 0)) as remote:
            if request.startswith(b'GET /api/v1/network/self HTTP/1.1\r\n'):
                checks.append(host)
                print('SOCKS5 network check', host)
                remote.sendall(request)
                self.pump(client, remote)
                return
            method, path, _ = request.split(b' ', 2)
            if method in (b'OPTIONS', b'GET', b'POST') and re.fullmatch(
                    rb'/api/v1/(auth/login|channels/[0-9]+/messages|media(?:/[a-f0-9]{32})?|p2p/ice|relay/ticket)', path):
                print('SOCKS5', host, method.decode(), path.split(b'/')[3].decode())
                remote.sendall(request)
                self.pump(client, remote)
                return
            assert request.startswith(b'GET /api/v1/relay/stream HTTP/1.1\r\n')
            assert b'sec-websocket-protocol: rchat-relay, rchat-relay.' in request.lower()
            seen.append(host)
            print('SOCKS5 relay upgrade', host)
            remote.sendall(request)
            try:
                self.pump(client, remote)
            finally:
                closed.append(host)

    def pump(self, client, remote):
        while True:
            ready, _, _ = select.select([client, remote], [], [], 30)
            if not ready:
                return
            for src in ready:
                raw = src.recv(65536)
                if not raw:
                    return
                (remote if src is client else client).sendall(raw)


class Page(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if embedded:
            api(3020, 'health')
            if not resuming and not preview.is_set() and self.path == '/':
                token, channel = create_account(3020, 'testhost')
                api(3020, f'channels/{channel}/messages', {'content': 'http://story.example/news'}, token)
                assert preview.wait(8), 'The posted link did not reach the proxy'
        # Resume with the fixture's existing session, as the app does after a
        # restart. The initial load must obtain its own session through WebKit.
        sessions = [token for _, token in data] if resuming else []
        fixture = json.dumps(dict(data=[info for info, _ in data], sessions=sessions,
                                  resuming=resuming)).replace('<', r'\u003c')
        body = ('<!DOCTYPE html><title>Smoke</title><script id="fixture" type="application/json">'
                + fixture + '</script>').encode()
        self.send_response(200)
        self.send_header('Cache-Control', 'no-store')
        self.send_header('Content-Type', 'text/html')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def api(port, path, payload=None, token=None):
    conn = http.client.HTTPConnection(loopback, port, timeout=5, source_address=('127.0.0.2', 0))
    headers = {'Content-Type': 'application/json'}
    if token:
        headers['Authorization'] = 'Bearer ' + token
    conn.request('GET' if payload is None else 'POST', '/api/v1/' + path,
                 json.dumps(payload) if payload is not None else None, headers)
    response = conn.getresponse()
    assert response.status in (200, 201), (path, response.status)
    return json.loads(response.read())


def create_account(port, name):
    token = api(port, 'auth/register', {'username': name, 'password': 'fixture-strong-pass-8',
                'avatar_kind': 'identicon'})['token']
    club = api(port, 'servers', {'name': 'testroom'}, token)
    channel = next(room['id'] for room in club['channels'] if room['kind'] == 'text')
    return token, channel


def instance(stack, home, idx, host, port):
    low = 49100 + idx * 200
    run = home / host
    run.mkdir()
    env = dict(os.environ, HOST=loopback, SERVER_PORT=str(port), APP_MODE='api-only',
               FEATURE_POW='false', RELAY_ENABLED='true', RELAY_STREAM='true',
               RELAY_HOST='relay.' + host, RELAY_PORT=str(3478 + idx),
               RELAY_MIN_PORT=str(low), RELAY_MAX_PORT=str(low + 127),
               RELAY_PUBLIC_IP=loopback, RELAY_ALLOW_PRIVATE='true',
               ALLOWED_HOSTS=f'{host}:{port}', RUST_LOG='error')
    command = ['/server']
    if Path('/hostlib/ld.so').exists():
        command = ['/hostlib/ld.so', '--library-path', '/hostlib', '/server']
    process = subprocess.Popen(command, env=env, cwd=run)

    def stop():
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
    stack.callback(stop)
    for _ in range(200):
        assert process.poll() is None, 'instance stopped'
        try:
            api(port, 'health')
            break
        except ConnectionError:
            time.sleep(0.1)
    name = 'fixture' + str(idx)
    token, channel = create_account(port, name)
    return dict(origin=f'http://{host}:{port}', owner=dict(kind='account', id=name + '@' + host),
                username=name, channel=channel, servers=[], stream=0, ticket=None), token


if {name for _, name in socket.if_nameindex()} != {'lo'}:
    raise RuntimeError('The relay test requires an isolated loopback namespace')
with tempfile.TemporaryDirectory() as work, contextlib.ExitStack() as cleanup:
    root = Path(work)
    for idx, (host, port) in enumerate(hosts.items()):
        data.append(instance(cleanup, root, idx, host, port))
    socks = cleanup.enter_context(socketserver.ThreadingTCPServer((loopback, 0), Hop))
    page = cleanup.enter_context(ThreadingHTTPServer((loopback, 1430), Page))
    for service in [socks, page]:
        service.daemon_threads = True
        threading.Thread(target=service.serve_forever, daemon=True).start()
        cleanup.callback(service.shutdown)
    private = root / 'data' / 'io.github.robbyv2.rchat'
    private.mkdir(parents=True)
    settings = dict(v=1, mode='chain', previewsThroughProxy=True, chain=[dict(id='linuxrig', kind='socks5',
                    host=loopback, port=socks.server_address[1])], rules=[
                    dict(tag=data[1][0]['owner'], use='direct')])
    (private / 'proxy.json').write_text(json.dumps(settings))
    env = dict(os.environ, RCHAT_SMOKE='/rig/linux_relay.js', XDG_CONFIG_HOME=str(root / 'config'), RUST_LOG='error',
               XDG_DATA_HOME=str(root / 'data'), XDG_CACHE_HOME=str(root / 'cache'))
    if embedded:
        env['RCHAT_SMOKE_SERVER'] = '3020'
    for resuming in (False, True):
        result = subprocess.run(['/app'], env=env, cwd=root, timeout=65, stdout=subprocess.PIPE, text=True)
        print(result.stdout)
        verdict = 'resumed-data' if resuming else 'paused'
        assert result.returncode == 0 and 'SMOKE PASS /' + verdict in result.stdout
        if embedded:
            assert 'SMOKE SERVER Running' in result.stdout
            assert preview.is_set()
        assert sorted(seen) == sorted(hosts), seen
        assert sorted(closed) == sorted(hosts), closed
        assert sorted(checks) == sorted(hosts), checks
        checks.clear()
        seen.clear()
        closed.clear()
        persisted = json.loads((private / 'proxy.json').read_text())
        assert persisted.get('paused', False) is (not resuming)

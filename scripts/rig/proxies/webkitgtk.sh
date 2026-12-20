#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
# Mount only the disposable executable directory and the test source.
build_dir="${HOME}/.build/rchat/webkitgtk"
mkdir -p "$build_dir"
docker run --rm --init -i --network=none --cap-drop=ALL --security-opt=no-new-privileges \
  -v "$PWD/webkitgtk.c:/test.c:ro" -v "$build_dir:/run-test" \
  -e WEBKIT_DISABLE_COMPOSITING_MODE=1 -e NO_AT_BRIDGE=1 \
  "${RCHAT_DESKTOP_BUILD_IMAGE:-n-desk-build:latest}" bash -ec '
  cc -Wall -Wextra -Werror -o /run-test/check /test.c $(pkg-config --cflags --libs webkit2gtk-4.1)
  exec timeout 35 xvfb-run -a dbus-run-session -- python3 -' <<'PY'
from socket import socket
from subprocess import Popen

def listen():
    s = socket()
    s.bind(("127.0.0.1", 0))
    s.listen()
    s.settimeout(12)
    return s

def read(s):
    s.settimeout(5)
    data = b""
    while b"\r\n\r\n" not in data:
        chunk = s.recv(4096)
        assert chunk and len(data) < 65536
        data += chunk
    return data

def exact(peer, length):
    data = b""
    while len(data) < length:
        block = peer.recv(length - len(data))
        assert block
        data += block
    return data

def field(peer):
    return exact(peer, exact(peer, 1)[0])

with listen() as proxy, listen() as direct:
    url = "https://webview.invalid/"
    for target in [url, f"http://127.0.0.1:{direct.getsockname()[1]}/"]:
        process = Popen(["/run-test/check", str(proxy.getsockname()[1]), target])
        try:
            if target == url:
                with proxy.accept()[0] as peer:
                    peer.settimeout(5)
                    assert exact(peer, 1) == b"\x05" and 2 in field(peer)
                    peer.sendall(b"\x05\x02")
                    assert exact(peer, 1) == b"\x01"
                    assert field(peer) == b"rchat" and field(peer) == b"fixture"
                    peer.sendall(b"\x01\x00")
                    assert exact(peer, 4) == b"\x05\x01\x00\x03"
                    assert field(peer) == b"webview.invalid" and exact(peer, 2) == (443).to_bytes(2, "big")
                    print("WebKitGTK authenticated and passed the host name to SOCKS5")
            else:
                with direct.accept()[0] as bypass:
                    request = read(bypass)
                    assert request.startswith(b"GET / ")
                    assert b"proxy-authorization" not in request.lower()
                    print("WebKitGTK bypassed the loopback service")
        finally:
            process.terminate()
            process.wait()
PY

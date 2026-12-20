"""Loopback fixtures. A request can select only a named fixture, never a network address."""
import asyncio
import base64
import hashlib
import json
import os
import platform
import secrets
import socket
import ssl
import subprocess
import tarfile
from contextlib import AsyncExitStack, asynccontextmanager
from pathlib import Path

LOCAL = "127.0.0.1"
PORTS = {"echo": 18080, "http": 18101, "https": 18102, "socks4a": 18103,
         "socks5": 18104, "auth": 18105}
# Only the test destination and the two possible second hops exist.
TARGETS = {(name + ".test", PORTS[name]): name for name in ("echo", "http", "auth")}
METHODS = ("2022-blake3-aes-128-gcm", "2022-blake3-aes-256-gcm",
           "2022-blake3-chacha20-poly1305", "aes-256-gcm", "chacha20-ietf-poly1305")


def install():
    if {name for _, name in socket.if_nameindex()} != {"lo"}:
        raise RuntimeError("The test container must have only loopback")
    release = Path("/release.tar.xz")
    checksums = dict(line.split() for line in Path("/SHA256SUMS").read_text().splitlines())
    with release.open("rb") as source:
        name = checksums.get(hashlib.file_digest(source, "sha256").hexdigest(), "")
    if not name.endswith(f".{platform.machine()}-unknown-linux-musl.tar.xz"):
        raise RuntimeError("Unexpected release archive. Remove the cached archive and retry.")
    for filename in ("sslocal", "ssserver"):
        with tarfile.open(release) as archive:
            with archive.extractfile(filename) as source:
                Path(filename).write_bytes(source.read())
        Path(filename).chmod(0o700)
    subprocess.run([
        "openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
        "-nodes", "-days", "1", "-subj", "/CN=https.test",
        "-addext", "subjectAltName=DNS:https.test,IP:127.0.0.1",
        "-addext", "basicConstraints=critical,CA:FALSE", "-out", "cert.pem", "-keyout", "key.pem",
    ], check=True, stderr=subprocess.DEVNULL)


async def sized(reader):
    return await reader.readexactly((await reader.readexactly(1))[0])


class Rig:
    def __init__(self):
        self.seen = []
        self.password = secrets.token_hex(16).encode()
        self.echoes = 0

    async def request(self, kind, reader, writer):
        if kind in ("http", "https"):
            data = await reader.readuntil(b"\r\n\r\n")
            method, address, version = data.split(b"\r\n", 1)[0].split()
            if method != b"CONNECT" or version != b"HTTP/1.1":
                return None
            host, port = address.rsplit(b":", 1)
            return (host.decode("ascii"), int(port))
        if kind == "socks4a":
            head = await reader.readexactly(8)
            if head[:2] != b"\x04\x01" or head[4:] != b"\0\0\0\x01":
                return None
            await reader.readuntil(b"\0")
            host = (await reader.readuntil(b"\0"))[:-1]
            return (host.decode("ascii"), int.from_bytes(head[2:4]))
        if await reader.readexactly(1) != b"\x05":
            return None
        methods = await sized(reader)
        method = 2 if kind == "auth" else 0
        if method not in methods:
            writer.write(b"\x05\xff")
            return None
        writer.write(bytes((5, method)))
        if method == 2:
            if (await reader.readexactly(1) != b"\x01" or await sized(reader) != b"fixture"
                    or await sized(reader) != self.password):
                writer.write(b"\x01\x01")
                return None
            writer.write(b"\x01\x00")
        if await reader.readexactly(4) != b"\x05\x01\x00\x03":
            return None
        return ((await sized(reader)).decode("ascii"), int.from_bytes(await reader.readexactly(2)))

    async def serve(self, kind, reader, writer):
        try:
            async with asyncio.timeout(10):
                while kind != "echo":
                    request = await self.request(kind, reader, writer)
                    if request is None:
                        return
                    self.seen.append((kind, *request))
                    destination = TARGETS.get(request)
                    if destination is None or destination == kind:
                        return
                    if kind in ("http", "https"):
                        writer.write(b"HTTP/1.1 200 Connection established\r\n\r\n")
                    elif kind == "socks4a":
                        writer.write(b"\x00\x5a" + bytes(6))
                    else:
                        writer.write(b"\x05\x00\x00\x01" + bytes(6))
                    kind = destination
                self.echoes += 1
                while chunk := await reader.read(65536):
                    writer.write(chunk)
                    await writer.drain()
        except (TimeoutError, ValueError, ConnectionError, asyncio.IncompleteReadError):
            pass
        finally:
            writer.close()

    @asynccontextmanager
    async def running(self):
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain("cert.pem", "key.pem")
        async with AsyncExitStack() as stack:
            for name, port in PORTS.items():
                server = await asyncio.start_server(
                    lambda r, w, kind=name: self.serve(kind, r, w), LOCAL, port,
                    limit=8192, ssl=tls if name == "https" else None,
                )
                await stack.enter_async_context(server)
            yield self


@asynccontextmanager
async def shadowsocks(method):
    key = base64.b64encode(os.urandom(16 if "aes-128" in method else 32)).decode()
    config = {"server": LOCAL, "server_port": 18106, "password": key, "method": method}
    path = Path("server.json")
    path.write_text(json.dumps(config))
    processes = []
    try:
        for binary, port, args in (
            ("ssserver", config["server_port"], []),
            ("sslocal", 18107, ["-b", LOCAL + ":18107", "--protocol", "tunnel",
                                "-f", f"{LOCAL}:{PORTS['echo']}"]),
        ):
            process = await asyncio.create_subprocess_exec(
                "./" + binary, "-c", str(path), "--worker-threads", "1", *args,
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            processes.append(process)
            # Wait for the listener without opening a connection or counting a fake request.
            async with asyncio.timeout(5):
                while not any(line.split()[1].endswith(f":{port:04X}") and line.split()[3] == "0A"
                              for line in Path("/proc/net/tcp").read_text().splitlines()[1:]):
                    if process.returncode is not None:
                        raise RuntimeError(f"{binary} exited with {process.returncode}")
                    await asyncio.sleep(0.02)
        yield 18107, key.encode()
    finally:
        for process in reversed(processes):
            if process.returncode is None:
                process.terminate()
            await process.wait()
        path.unlink()

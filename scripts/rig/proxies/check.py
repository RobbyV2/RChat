"""Check the fixtures using the platform TLS client and byte-exact handshakes."""
import asyncio
import os
import resource
import ssl
import time
from contextlib import asynccontextmanager

from rig import LOCAL, METHODS, PORTS, Rig, install, shadowsocks


@asynccontextmanager
async def connect(port, tls=False):
    options = {}
    if tls:
        options.update(ssl=ssl.create_default_context(cafile="cert.pem"), server_hostname="https.test")
    async with asyncio.timeout(10):
        reader, writer = await asyncio.open_connection(LOCAL, port, **options)
        try:
            yield reader, writer
        finally:
            writer.close()
            await writer.wait_closed()


def sized(value):
    return bytes([len(value)]) + value


async def login(reader, writer, password):
    writer.write(b"\x05\x01\x02")
    assert await reader.readexactly(2) == b"\x05\x02"
    writer.write(b"\x01" + sized(b"fixture") + sized(password))
    return await reader.readexactly(2)


async def step(reader, writer, kind, target, password):
    name = (target + ".test").encode()
    port = PORTS[target]
    if kind in ("http", "https"):
        addr = name + b":" + str(port).encode()
        writer.write(b"CONNECT " + addr + b" HTTP/1.1\r\nHost: " + addr + b"\r\n\r\n")
        assert (await reader.readuntil(b"\r\n\r\n")).startswith(b"HTTP/1.1 200 ")
    elif kind == "socks4a":
        writer.write(b"\x04\x01" + port.to_bytes(2) + b"\0\0\0\x01\0" + name + b"\0")
        assert (await reader.readexactly(8))[:2] == b"\x00\x5a"
    else:
        if kind == "auth":
            assert await login(reader, writer, password) == b"\x01\x00"
        else:
            writer.write(b"\x05\x01\x00")
            assert await reader.readexactly(2) == b"\x05\x00"
        writer.write(b"\x05\x01\x00\x03" + sized(name) + port.to_bytes(2))
        assert (await reader.readexactly(10))[:4] == b"\x05\x00\x00\x01"


async def echo(reader, writer):
    data = os.urandom(131073)
    writer.write(data)
    await writer.drain()
    assert await reader.readexactly(len(data)) == data


async def forward(path, key):
    load = os.getenv("RCHAT_RIG_LOAD", "0")
    begin = resource.getrusage(resource.RUSAGE_CHILDREN)
    start = time.monotonic()
    child = await asyncio.create_subprocess_exec(
        "/forwarder", *path, stdin=asyncio.subprocess.PIPE,
        env={"SSL_CERT_FILE": "/work/cert.pem", "SSL_CERT_DIR": "/work/empty",
             "RCHAT_RIG_LOAD": load},
    )
    try:
        async with asyncio.timeout(15):
            await child.communicate(key)
            assert child.returncode == 0, path
    finally:
        if child.returncode is None:
            child.kill()
            await child.wait()
    if load == "1":
        end = resource.getrusage(resource.RUSAGE_CHILDREN)
        cpu = end.ru_utime + end.ru_stime - begin.ru_utime - begin.ru_stime
        print(f"forwarder_cpu={100 * cpu / (time.monotonic() - start):.1f}% load={os.getloadavg()}")
    print("Rust forwarder:", " + ".join(path), "passed")


async def check():
    os.umask(0o077)
    install()
    native = os.access("/forwarder", os.X_OK)
    async with Rig().running() as rig:
        async with connect(PORTS["auth"]) as pair:
            assert await login(*pair, b"wrong") == b"\x01\x01"
        async with connect(PORTS["auth"]) as (reader, writer):
            writer.write(b"\x05\x01\x00")
            assert await reader.readexactly(2) == b"\x05\xff"
        assert rig.echoes == 0 and not rig.seen
        try:
            async with asyncio.timeout(10):
                _, writer = await asyncio.open_connection(
                    LOCAL, PORTS["https"], ssl=ssl.create_default_context(cafile="cert.pem"),
                    server_hostname="wrong.test",
                )
        except ssl.SSLCertVerificationError:
            pass
        else:
            writer.close()
            raise AssertionError("A certificate for a different name was accepted")
        async with connect(PORTS["http"]) as (reader, writer):
            writer.write(b"CONNECT other.test:443 HTTP/1.1\r\nHost: other.test:443\r\n\r\n")
            assert await reader.read(1) == b""
        assert rig.seen == [("http", "other.test", 443)] and rig.echoes == 0
        print("Authentication, TLS and unknown target refusals left the destination untouched")
        for path in (["http"], ["https"], ["socks4a"], ["socks5"], ["auth"],
                     ["http", "auth"], ["auth", "http"]):
            expected = []
            rig.seen.clear()
            async with connect(PORTS[path[0]], path[0] == "https") as pair:
                for kind, target in zip(path, path[1:] + ["echo"], strict=True):
                    await step(*pair, kind, target, rig.password)
                    expected.append((kind, target + ".test", PORTS[target]))
                await echo(*pair)
                assert rig.seen == expected
                print(" + ".join(path), "remote names and binary echo passed")
            if native:
                rig.seen.clear()
                await forward(path, rig.password)
                assert rig.seen == expected
        for method in METHODS:
            async with shadowsocks(method) as (port, key):
                async with connect(port) as pair:
                    await echo(*pair)
                    print(method, "binary echo passed")
                if native:
                    await forward([method], key)
        assert rig.echoes == (7 + len(METHODS)) * (2 if native else 1)


if __name__ == "__main__":
    asyncio.run(check())

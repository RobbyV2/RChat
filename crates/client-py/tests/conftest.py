"""Exercise the installed wheel against a disposable RChat instance."""

import os
import socket
import subprocess
import sys
import time
import urllib.error
import urllib.request
from urllib.parse import quote
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[3]
DEBUG = ROOT / "target" / "debug"
EXE = ".exe" if sys.platform == "win32" else ""


@pytest.fixture(scope="session")
def site(tmp_path_factory):
    directory = tmp_path_factory.mktemp("rchat")
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    origin = f"http://127.0.0.1:{port}"
    database = quote((directory / "site.db").as_posix(), safe="/")
    database_url = "sqlite://" + database + "?mode=rwc"
    env = {
        key: os.environ[key]
        for key in ("SYSTEMROOT", "PATH", "TEMP", "TMP", "TMPDIR")
        if key in os.environ
    }
    env.update(
        DATABASE_URL=database_url,
        HOST="127.0.0.1",
        HOSTNAME="127.0.0.1",
        SERVER_PORT=str(port),
        # Keep both port settings on the same disposable listener. Some Windows builds
        # still consult PORT while constructing their runtime configuration.
        PORT=str(port),
        APP_MODE="api-only",
        PUBLIC_URL=origin,
        RUST_LOG="error",
        SERVER_REGISTRATION="open",
        FEATURE_POW="off",
        FEATURE_ONBOARDING="off",
        FEATURE_TWO_FACTOR="on",
        PEERJS_BUILTIN="true",
        RARE_REQUESTS_PER_HOUR="0",
        RARE_REQUESTS_PER_DAY="0",
    )
    binary = Path(os.environ.get("RCHAT_SERVER", DEBUG / f"server{EXE}")).resolve()
    server = subprocess.Popen(
        [binary], cwd=directory, env=env, stdout=subprocess.DEVNULL
    )
    try:
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline and server.poll() is None:
            try:
                with urllib.request.urlopen(
                    origin + "/api/ready", timeout=1
                ) as response:
                    if response.status == 200:
                        break
            except (urllib.error.URLError, TimeoutError):
                time.sleep(0.1)
        else:
            pytest.fail("The local RChat server failed to start")
        yield origin
    finally:
        if server.poll() is None:
            server.terminate()
        server.wait(timeout=15)

"""Build and install the local wheel without writing an extension into the sources."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import venv


def main() -> None:
    if sys.version_info < (3, 10):
        raise SystemExit("RChat requires Python 3.10 or later")
    project = Path(__file__).resolve().parent
    output = Path.home() / ".build" / "rchat" / "python"
    environment = output / "venv"
    windows = os.name == "nt"
    scripts = environment / ("Scripts" if windows else "bin")
    python = scripts / ("python.exe" if windows else "python")
    uv = shutil.which("uv")
    if not python.is_file():
        if uv:
            subprocess.run(
                [uv, "venv", "--python", sys.executable, environment], check=True
            )
        else:
            venv.create(environment, with_pip=True)
    pip = (
        [uv, "pip", "install", "--python", python]
        if uv
        else [python, "-m", "pip", "install"]
    )
    subprocess.run([*pip, "maturin>=1.10,<2"], check=True)
    with tempfile.TemporaryDirectory(dir=output) as wheels:
        subprocess.run(
            [
                scripts / ("maturin.exe" if windows else "maturin"),
                "build",
                "--locked",
                "--manifest-path",
                project / "Cargo.toml",
                "--out",
                wheels,
                "--interpreter",
                python,
            ],
            check=True,
            env=dict(os.environ, PYO3_PYTHON=str(python), VIRTUAL_ENV=str(environment)),
        )
        (wheel,) = Path(wheels).glob("*.whl")
        subprocess.run([*pip, "--force-reinstall", wheel], check=True)
    print(f"Run your script with {python}")


if __name__ == "__main__":
    main()

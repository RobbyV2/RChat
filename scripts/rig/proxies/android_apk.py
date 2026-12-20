"""Pick a debug APK by the native library it contains, including universal APKs."""
import sys
from pathlib import Path
from zipfile import ZipFile


def select(folder):
    for path in sorted(folder.rglob('*.apk')):
        with ZipFile(path) as apk:
            if 'lib/x86_64/librchat_desktop.so' in apk.namelist():
                return path
    raise FileNotFoundError('No APK contains RChat for x86_64')


if __name__ == '__main__':
    print(select(Path(sys.argv[1])))

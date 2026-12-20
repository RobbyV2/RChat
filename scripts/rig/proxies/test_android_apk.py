import tempfile
import unittest
from pathlib import Path
from zipfile import ZipFile

from android_apk import select


class ApkTest(unittest.TestCase):
    def test_uses_packaged_abi_even_when_the_name_suggests_otherwise(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            with ZipFile(root / 'app-x86_64.apk', 'w') as apk:
                apk.writestr('lib/arm64-v8a/librchat_desktop.so', b'')
                apk.writestr('lib/x86_64/libsupport.so', b'')
            with self.assertRaises(FileNotFoundError):
                select(root)
            universal = root / 'app-debug.apk'
            with ZipFile(universal, 'w') as apk:
                for abi in ('arm64-v8a', 'x86_64'):
                    apk.writestr(f'lib/{abi}/librchat_desktop.so', b'')
            self.assertEqual(select(root), universal)


if __name__ == '__main__':
    unittest.main()

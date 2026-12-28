import io
import struct
import tempfile
import unittest
from pathlib import Path
from zipfile import ZipFile

from android_alignment import PAGE, TARGETS, check_elf, check_package


def library(abi, alignment=PAGE, address=PAGE, segment_type=1):
    """Minimal ELF headers with a valid first load and a configurable second."""
    size, machine = TARGETS[abi]
    header = bytearray(64)
    struct.pack_into('<4sBBB', header, 0, b'\x7fELF', size, 1, 1)
    struct.pack_into('<HH', header, 16, 3, machine)
    if size == 2:
        struct.pack_into('<Q', header, 32, len(header))
        struct.pack_into('<HH', header, 54, 56, 2)
        program = '<IIQQQQQQ'
        tail = [segment_type, 5, 0, address, address, 32, 32, alignment]
    else:
        struct.pack_into('<I', header, 28, len(header))
        struct.pack_into('<HH', header, 42, 32, 2)
        program = '<IIIIIIII'
        tail = [segment_type, 0, address, address, 32, 32, 5, alignment]
    return header + struct.pack(program, segment_type, 0, 0, 0, 0, 0, 0, PAGE) + struct.pack(program, *tail)


class AndroidAlignment(unittest.TestCase):
    def test_elf_headers(self):
        for abi in TARGETS:
            with self.subTest(abi=abi):
                check_elf(io.BytesIO(library(abi)), abi)
                for data in (
                    library(abi, alignment=4096),
                    library(abi, address=4096),
                    library(abi, segment_type=4),
                    library(abi)[:-1],
                    b'not an ELF file',
                ):
                    with self.assertRaises(ValueError):
                        check_elf(io.BytesIO(data), abi)

    def test_rejects_the_wrong_architecture(self):
        with self.assertRaises(ValueError):
            check_elf(io.BytesIO(library('arm64-v8a')), 'x86_64')

    def test_checks_all_packaged_libraries_and_requires_all_targets(self):
        with tempfile.TemporaryDirectory() as folder:
            for extension, prefix in [('apk', 'lib/'), ('aab', 'base/lib/')]:
                path = Path(folder, 'app.' + extension)
                with ZipFile(path, 'w') as archive:
                    archive.writestr('classes.dex', b'')
                with self.assertRaisesRegex(ValueError, 'missing librchat_desktop'):
                    check_package(path)
                with ZipFile(path, 'a') as archive:
                    for abi in TARGETS:
                        archive.writestr(f'{prefix}{abi}/librchat_desktop.so', library(abi))
                self.assertEqual(check_package(path), len(TARGETS))
                with ZipFile(path, 'a') as archive:
                    archive.writestr(f'{prefix}x86_64/libextra.so', library('x86_64', 4096))
                with self.assertRaisesRegex(ValueError, 'libextra.so: PT_LOAD 2'):
                    check_package(path)


if __name__ == '__main__':
    unittest.main()

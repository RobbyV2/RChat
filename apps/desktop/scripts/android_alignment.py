"""Check ELF load alignment inside RChat's universal Android APKs and bundles.

zipalign checks each native library's location in the APK. Its ELF segments
also have to be loadable on 16 KiB systems, independently of that location.
"""
import argparse
import struct
from pathlib import Path
from zipfile import ZipFile

PAGE = 16384
# ELF class and machine for every ABI requested by mobile.yml.
TARGETS = {'arm64-v8a': (2, 183), 'armeabi-v7a': (1, 40), 'x86_64': (2, 62)}


def check_elf(stream, abi):
    header = stream.read(64)
    if len(header) < 64 or header[:4] != b'\x7fELF' or header[5] != 1:
        raise ValueError('expected a little-endian ELF library')
    kind, machine = struct.unpack_from('<HH', header, 16)
    if kind != 3 or TARGETS.get(abi) != (header[4], machine):
        raise ValueError(f'expected a shared library for {abi}')

    # ELF32 and ELF64 put e_phoff, e_phentsize and p_flags in different places.
    wide = header[4] == 2
    offset, = struct.unpack_from('<Q' if wide else '<I', header, 32 if wide else 28)
    stride, count = struct.unpack_from('<HH', header, 54 if wide else 42)
    segment = struct.Struct('<IIQQQQQQ' if wide else '<IIIIIIII')
    if stride != segment.size:
        raise ValueError('invalid program header size')
    stream.seek(offset)
    loads = 0
    for _ in range(count):
        raw = stream.read(stride)
        if len(raw) != stride:
            raise ValueError('truncated program header table')
        fields = segment.unpack(raw)
        if fields[0] != 1:  # PT_LOAD
            continue
        loads += 1
        file_offset, address = fields[2:4] if wide else fields[1:3]
        alignment = fields[-1]
        if alignment < PAGE or alignment & (alignment - 1) or (address - file_offset) % alignment:
            raise ValueError(
                f'PT_LOAD {loads} cannot map on 16 KiB pages '
                f'(align={alignment}, offset={file_offset:#x}, vaddr={address:#x})'
            )
    if not loads:
        raise ValueError('no PT_LOAD segments')


def check_package(path):
    libraries = set()
    abis = set()
    with ZipFile(path) as package:
        for item in package.infolist():
            parts = item.filename.split('/')
            # AAB entries have a leading module name, typically "base".
            if path.suffix == '.aab':
                parts = parts[1:]
            if len(parts) != 3 or parts[0] != 'lib' or not parts[2].endswith('.so'):
                continue
            if item.filename in libraries:
                raise ValueError(f'duplicate entry {item.filename}')
            libraries.add(item.filename)
            _, abi, library = parts
            with package.open(item) as stream:
                try:
                    check_elf(stream, abi)
                except ValueError as error:
                    raise ValueError(f'{item.filename}: {error}') from error
            if library == 'librchat_desktop.so':
                abis.add(abi)
    missing = TARGETS.keys() - abis
    if missing:
        raise ValueError(f'missing librchat_desktop.so for {", ".join(sorted(missing))}')
    return len(libraries)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('packages', nargs='+', type=Path)
    for archive in parser.parse_args().packages:
        try:
            total = check_package(archive)
        except ValueError as failure:
            raise SystemExit(f'{archive}: {failure}') from failure
        print(f'{archive}: all {total} native libraries support 16 KiB ELF alignment')

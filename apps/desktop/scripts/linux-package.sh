#!/usr/bin/env bash
# Inspect the package payload in the runner's temporary directory without installing it.
set -euo pipefail
package=$(realpath "$1")
root=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/rchat-package.XXXXXXXX")
trap 'rm -rf -- "$root"' EXIT
trap 'echo "linux-package.sh failed at line $LINENO on $package" >&2' ERR
case "$package" in
  *.deb) dpkg-deb --extract "$package" "$root" ;;
  *.rpm)
    python3 - "$package" "$root" <<'PY'
import bz2, gzip, lzma, struct, subprocess, sys

rpm_path, out_dir = sys.argv[1], sys.argv[2]
with open(rpm_path, "rb") as f:
    data = f.read()
if data[:4] != b"\xed\xab\xee\xdb":
    raise SystemExit("not an rpm archive")
pos = 96
for i in range(2):
    if data[pos : pos + 4] != b"\x8e\xad\xe8\x01":
        raise SystemExit(f"bad rpm header {i} at {pos}")
    nindex, hsize = struct.unpack(">II", data[pos + 8 : pos + 16])
    pos += 16 + nindex * 16 + hsize
    if i == 0 and pos % 8:
        pos += 8 - (pos % 8)
payload = data[pos:]
if payload.startswith(b"\x1f\x8b"):
    cpio_data = gzip.decompress(payload)
elif payload.startswith(b"\xfd7zXZ\x00"):
    cpio_data = lzma.decompress(payload)
elif payload.startswith(b"BZh"):
    cpio_data = bz2.decompress(payload)
elif payload.startswith(b"\x28\xb5\x2f\xfd"):
    cpio_data = subprocess.run(["zstd", "-dc"], input=payload, check=True, capture_output=True).stdout
else:
    raise SystemExit(f"unknown rpm payload magic: {payload[:8]!r}")
subprocess.run(["cpio", "--quiet", "-idm", "--no-absolute-filenames"], cwd=out_dir, input=cpio_data, check=True)
PY
    ;;
  *.AppImage)
    (cd "$root" && APPIMAGE_EXTRACT_AND_RUN=1 "$package" --appimage-extract >/dev/null)
    appdir="$root/squashfs-root"
    test -x "$appdir/usr/bin/rchat"
    id=io.github.robbyv2.rchat
    desktop_file="$appdir/usr/share/applications/$id.desktop"
    test -s "$desktop_file"
    desktop-file-validate "$desktop_file"
    grep -Fx "Icon=$id" "$desktop_file"
    grep -Fx "StartupWMClass=$id" "$desktop_file"
    for size in 32 64 128; do
      test -s "$appdir/usr/share/icons/hicolor/${size}x${size}/apps/$id.png"
    done
    test -s "$appdir/usr/share/icons/hicolor/256x256/apps/$id.png"
    (cd "$root" && "$appdir/usr/bin/rchat" --server-smoke >"$root/appimage-smoke.log")
    grep -q '^SERVER SMOKE PASS' "$root/appimage-smoke.log"
    exit 0
    ;;
  *) exit 1 ;;
esac

id=io.github.robbyv2.rchat
share="$root/usr/share"
entry="$share/applications/$id.desktop"
test -x "$root/usr/bin/rchat"
desktop-file-validate "$entry"
grep -Fx "StartupWMClass=$id" "$entry"
grep -Fx "Icon=$id" "$entry"
grep -Fx 'Exec=rchat %u' "$entry"
grep -Fx 'MimeType=x-scheme-handler/rchat;application/x-rchat;' "$entry"
for size in 32 64 128 256; do
  test -s "$share/icons/hicolor/${size}x${size}/apps/$id.png"
done
# The compatibility launcher cannot compete in menus or the handler selection dialog.
grep -Fx 'NoDisplay=true' "$share/applications/rchat.desktop"
update-desktop-database "$share/applications"
grep -F "x-scheme-handler/rchat=$id.desktop;" "$share/applications/mimeinfo.cache"
grep -F "application/x-rchat=$id.desktop;" "$share/applications/mimeinfo.cache"
XDG_DATA_DIRS="$share" update-mime-database "$share/mime"
grep -F 'application/x-rchat:*.rchat' "$share/mime/globs2"

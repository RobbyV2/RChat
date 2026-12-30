#!/usr/bin/env bash
# Inspect the package payload in the runner's temporary directory without installing it.
set -euo pipefail
package=$(realpath "$1")
repo=$(cd "$(dirname "$0")/../../.." && pwd)
root=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/rchat-package.XXXXXXXX")
trap 'rm -rf -- "$root"' EXIT
trap 'echo "linux-package.sh failed at line $LINENO on $package" >&2' ERR
payload="$root"
id=io.github.robbyv2.rchat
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
    payload="$root/squashfs-root"
    test -x "$payload/AppRun"
    launchers=("$payload"/*.desktop)
    test "${#launchers[@]}" = 1
    test "${launchers[0]}" = "$payload/$id.desktop"
    test ! -L "$payload/$id.desktop"
    desktop-file-validate "$payload/$id.desktop"
    # appimagetool writes its version to the root launcher only.
    version=${package##*/rchat_}
    grep -Fx "X-AppImage-Version=${version%_*.AppImage}" "$payload/$id.desktop"
    sed '/^X-AppImage-Version=/d' "$payload/$id.desktop" |
      cmp - "$payload/usr/share/applications/$id.desktop"
    if grep -Eq '^(NoDisplay=true|Hidden=true|TryExec=)' "$payload/$id.desktop"; then exit 1; fi
    test ! -L "$payload/$id.png"
    cmp "$payload/$id.png" "$payload/usr/share/icons/hicolor/256x256/apps/$id.png"
    test "$(readlink "$payload/.DirIcon")" = "$id.png"
    # Exercise AppRun as well as the built binary, including argument forwarding.
    (cd "$root" && APPDIR="$payload" APPIMAGE="$package" "$payload/AppRun" --server-smoke > "$root/appimage-smoke.log")
    grep -q '^SERVER SMOKE PASS' "$root/appimage-smoke.log"
    ;;
  *) exit 1 ;;
esac

share="$payload/usr/share"
entry="$share/applications/$id.desktop"
test -x "$payload/usr/bin/rchat"
cmp "$share/doc/rchat/copyright" "$repo/LICENSE"
cmp "$share/metainfo/$id.appdata.xml" "$repo/apps/desktop/src-tauri/linux/$id.metainfo.xml"
appstreamcli validate --no-net "$share/metainfo/$id.appdata.xml"
cmp "$share/mime/packages/$id.xml" "$repo/apps/desktop/src-tauri/linux/$id.xml"
desktop-file-validate "$entry"
grep -Fx "StartupWMClass=$id" "$entry"
grep -Fx "Icon=$id" "$entry"
grep -Fx 'Exec=rchat %u' "$entry"
grep -Fx 'MimeType=x-scheme-handler/rchat;application/x-rchat;' "$entry"
for size in 32 64 128 256; do
  test -s "$share/icons/hicolor/${size}x${size}/apps/$id.png"
done
# The compatibility launcher cannot compete in menus or the handler selection dialog.
desktop-file-validate "$share/applications/rchat.desktop"
grep -Fx 'NoDisplay=true' "$share/applications/rchat.desktop"
if grep -q '^MimeType=' "$share/applications/rchat.desktop"; then exit 1; fi
update-desktop-database "$share/applications"
grep -F "x-scheme-handler/rchat=$id.desktop;" "$share/applications/mimeinfo.cache"
grep -F "application/x-rchat=$id.desktop;" "$share/applications/mimeinfo.cache"
XDG_DATA_DIRS="$share" update-mime-database "$share/mime"
grep -F 'application/x-rchat:*.rchat' "$share/mime/globs2"

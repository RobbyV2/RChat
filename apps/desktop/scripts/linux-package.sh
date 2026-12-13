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
    rpm2cpio "$package" > "$root/payload.cpio"
    (cd "$root" && cpio --quiet -idm --no-absolute-filenames < payload.cpio)
    rm -f "$root/payload.cpio"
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

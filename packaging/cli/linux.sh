#!/usr/bin/env bash
# Build Linux packages from the same native payload as the portable archive.
set -euo pipefail
version=$1
target=$2
dist=$(realpath "$3")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[a-zA-Z0-9.-]+)?$ ]]
case "$target" in
  linux-x86_64) deb_arch=amd64 ;;
  linux-aarch64) deb_arch=arm64 ;;
  *) echo "Unknown Linux target: $target" >&2; exit 1 ;;
esac
arch=${target#linux-}
[[ $(uname -m) == "$arch" ]]
work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/rchat-cli.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
spec=$(realpath "$(dirname "$0")/rchat-cli.spec")
cd "$work"
tar -xzf "$dist/rchat-cli_${version}_linux_${arch}.tar.gz"

# The portable CLI must also work on machines without a desktop session.
readelf -d rchat-cli > dynamic
while read -r library; do
  case "$library" in
    libc.so.6|libm.so.6|libgcc_s.so.1|libpthread.so.0|libdl.so.2|librt.so.1|ld-linux-x86-64.so.2|ld-linux-aarch64.so.1) ;;
    *) echo "Unexpected runtime dependency: $library" >&2; exit 1 ;;
  esac
done < <(awk '/\(NEEDED\)/ { gsub(/[][]/, "", $NF); print $NF }' dynamic)

install -Dm755 rchat-cli root/usr/bin/rchat-cli
install -Dm644 LICENSE root/usr/share/doc/rchat-cli/copyright
install -Dm644 README.txt root/usr/share/doc/rchat-cli/README.txt
install -Dm644 completions/rchat-cli.bash root/usr/share/bash-completion/completions/rchat-cli
install -Dm644 completions/_rchat-cli root/usr/share/zsh/site-functions/_rchat-cli
install -Dm644 completions/rchat-cli.fish root/usr/share/fish/vendor_completions.d/rchat-cli.fish
install -Dm644 -t root/usr/share/man/man1 man/*.1
gzip -n root/usr/share/man/man1/*.1

mkdir root/DEBIAN
cat > root/DEBIAN/control <<EOF
Package: rchat-cli
Version: ${version/-/\~}
Architecture: $deb_arch
Maintainer: RobbyV2 <RobbyV2@users.noreply.github.com>
Section: net
Priority: optional
Depends: libc6 (>= 2.35), libgcc-s1, ca-certificates
Description: Command-line client and server for RChat
EOF
deb="$dist/rchat-cli_${version}_${deb_arch}.deb"
dpkg-deb --build --root-owner-group root "$deb"
dpkg-deb -x "$deb" check-deb
diff -r root/usr check-deb/usr

# Follow the desktop's channel rules. RPM versions cannot contain a hyphen.
if [[ $version != *-* ]]; then
  rpmbuild -bb --define "_topdir $work/rpm" --define "_sourcedir $work/root" \
    --define "cli_version $version" "$spec"
  rpm="$dist/rchat-cli_${version}_${arch}.rpm"
  mv "rpm/RPMS/$arch/rchat-cli-$version-1.$arch.rpm" "$rpm"
  mkdir check-rpm
  (cd check-rpm && rpm2cpio "$rpm" | cpio --quiet -idm)
  diff -r root/usr check-rpm/usr
fi

#!/usr/bin/env bash
# Run from the repository root with a trusted local Linux server binary.
# Requires x86-64 KVM, QEMU, an installed kernel with virtio-blk, ext4 and
# zstd initramfs support built in, BusyBox, Bun, binutils, util-linux, bsdtar
# and e2fsprogs. Override KERNEL or BUSYBOX for other installation paths.
set -euo pipefail
server=${1:-target/debug/server}
kernel=${KERNEL:-/lib/modules/$(uname -r)/vmlinuz}
busybox=${BUSYBOX:-$(command -v busybox || echo /usr/lib/nix/busybox)}
[[ -x $server && -r $kernel && -x $busybox ]] || {
  echo 'Usage: KERNEL=/path/to/vmlinuz BUSYBOX=/path/to/busybox bash scripts/rig/linux_vm.sh [server]' >&2
  exit 2
}

out=${TMPDIR:-/tmp}
if command -v build-dir >/dev/null; then out=$(build-dir linux-vm); fi
build=$(mktemp -d "$out/rchat-boot.XXXXXXXX")
run=$(mktemp -d "${TMPDIR:-/tmp}/rchat-vm.XXXXXXXX")
trap 'rm -rf "$build" "$run"' EXIT
# The private staging directory stays mode 0700. Its guest directories must
# be traversable by UID 1000 even when the host shell uses a private umask.
umask 022
root=$build/root
mkdir -p "$root"/{bin,dev,proc,sys,tmp,data,scripts/{load,pow,rig}}
chmod 1777 "$root/tmp"
install -m 755 "$server" "$root/bin/server"
sha256sum "$root/bin/server" | awk '{print "Guest server SHA-256 " $1}'
install -m 755 "$busybox" "$root/bin/busybox"
install -m 755 "$(command -v bun)" "$root/bin/bun"
install -m 755 "$(command -v setpriv)" "$root/bin/setpriv"
for binary in "$root"/bin/*; do
  if [[ $(readelf -l "$binary") == *INTERP* ]]; then ldd "$binary"; fi
done | awk '$1 ~ /^\// {print $1} $2 == "=>" {print $3}' | sort -u |
  while read -r lib; do install -Dm755 "$lib" "$root$lib"; done

cat > "$root/init" <<'GUEST'
#!/bin/busybox sh
set -eu
export PATH=/bin NO_COLOR=1
busybox mount -t devtmpfs devtmpfs /dev
exec </dev/console >/dev/console 2>&1
trap 'busybox poweroff -f' EXIT
busybox mount -t proc proc /proc
busybox mount -t sysfs sysfs /sys
busybox ip link set lo up
busybox mount -t ext4 /dev/vda /data
busybox chown 1000:1000 /data
busybox uname -srmo
server version --json
cd /data
setpriv --reuid=1000 --regid=1000 --clear-groups --no-new-privs bun /scripts/rig/linux_vm.ts "$1"
cd /
busybox umount /data
echo "RCHAT_VM_OK $1"
GUEST
chmod +x "$root/init"
bsdtar -cf "$build/initramfs" --format=newc --zstd --options zstd:compression-level=1 \
  --uid 0 --gid 0 -C "$root" . -C "$PWD" \
  scripts/rig/linux_vm.ts scripts/load/{upgrade,pow}.ts scripts/pow/solve.mjs

# No host directories, existing disks, or network adapters are attached.
truncate -s 256M "$run/data.img"
mkfs.ext4 -q "$run/data.img"
for phase in seed verify; do
  timeout 300 qemu-system-x86_64 -nodefaults -accel kvm -cpu host -m 4G -smp 2 \
    -display none -serial stdio -nic none -no-reboot -kernel "$kernel" \
    -initrd "$build/initramfs" -append "console=ttyS0 rootfstype=ramfs quiet panic=1 -- $phase" \
    -drive "if=virtio,format=raw,file=$run/data.img" | sed -u 's/\r$//' | tee "$run/$phase.log"
  grep -Fxq "RCHAT_VM_OK $phase" "$run/$phase.log" || {
    echo "The Linux VM failed its $phase phase" >&2
    exit 1
  }
done

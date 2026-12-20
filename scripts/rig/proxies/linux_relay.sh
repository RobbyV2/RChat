#!/usr/bin/env bash
# Exercise the Linux smoke app and two instances inside one container with
# no external network. The test creates only temporary accounts and stores.
set -euo pipefail
app=$(realpath "${1:?expected a Linux smoke shell executable}")
server=$(realpath "${2:?expected a server executable}")
# Set RCHAT_RELAY_HOST_LIBS only when the native server uses a newer glibc
# than the desktop image. The shell itself keeps using the image's runtime.
libs=()
if [[ -n ${RCHAT_RELAY_HOST_LIBS:-} ]]; then
  runtime=$(realpath "$RCHAT_RELAY_HOST_LIBS")
  case "$(uname -m)" in
    x86_64) loader=ld-linux-x86-64.so.2 ;;
    aarch64) loader=ld-linux-aarch64.so.1 ;;
    *) echo 'Unsupported native runtime' >&2; exit 1 ;;
  esac
  libs+=(-v "$runtime/$loader:/hostlib/ld.so:ro")
  for file in libc.so.6 libm.so.6 libgcc_s.so.1; do
    libs+=(-v "$runtime/$file:/hostlib/$file:ro")
  done
fi
cd "$(dirname "$0")"
exec docker run --rm --init --network=none --cap-drop=ALL --security-opt=no-new-privileges \
  --cpus=4 --memory=6g --shm-size=256m \
  -v "$app:/app:ro" -v "$server:/server:ro" "${libs[@]}" -e RCHAT_TEST_EMBEDDED \
  -v "$PWD:/rig:ro" -e WEBKIT_DISABLE_COMPOSITING_MODE=1 -e WEBKIT_DISABLE_DMABUF_RENDERER=1 \
  -e NO_AT_BRIDGE=1 -e GDK_BACKEND=x11 -e LIBGL_ALWAYS_SOFTWARE=true \
  "${RCHAT_DESKTOP_BUILD_IMAGE:-n-desk-build:latest}" \
  timeout 150 xvfb-run -a dbus-run-session -- python3 -u /rig/linux_relay.py

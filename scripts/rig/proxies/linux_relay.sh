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
image="${RCHAT_DESKTOP_BUILD_IMAGE:-n-desk-build:latest}"
# Only the observer can read headers. No host network or host PID namespace
# is shared, and the app container has no Linux capabilities.
observer=$(docker run -d --init --network=none --user=0:0 --read-only --cap-drop=ALL --cap-add=NET_RAW \
  --security-opt=no-new-privileges -v "$PWD/network_headers.py:/observe.py:ro" \
  "$image" python3 -u /observe.py)
trap 'docker rm -f "$observer" >/dev/null' EXIT
docker exec "$observer" python3 -c '
from pathlib import Path
from time import sleep
for _ in range(100):
    if Path("/dev/shm/ready").exists():
        break
    sleep(0.05)
else:
    raise SystemExit("Packet observer did not start")
' || { docker logs "$observer"; exit 1; }
docker run --rm --init --network="container:$observer" --cap-drop=ALL --security-opt=no-new-privileges \
  --cpus=2 --memory=6g --shm-size=256m \
  -v "$app:/app:ro" -v "$server:/server:ro" "${libs[@]}" -e RCHAT_TEST_EMBEDDED \
  -v "$PWD:/rig:ro" -e WEBKIT_DISABLE_COMPOSITING_MODE=1 -e WEBKIT_DISABLE_DMABUF_RENDERER=1 \
  -e NO_AT_BRIDGE=1 -e GDK_BACKEND=x11 -e LIBGL_ALWAYS_SOFTWARE=true \
  "$image" \
  timeout 150 xvfb-run -a dbus-run-session -- python3 -u /rig/linux_relay.py
docker stop --timeout 5 "$observer" >/dev/null
docker logs "$observer"
[[ $(docker wait "$observer") == 0 ]]

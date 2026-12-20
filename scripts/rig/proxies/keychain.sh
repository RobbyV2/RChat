#!/usr/bin/env bash
# cargo build -p rchat-forwarder --example proxy_keychain
# scripts/rig/proxies/keychain.sh target/debug/examples/proxy_keychain
set -euo pipefail
[[ $# = 1 && -f "$1" && -x "$1" ]] || { echo "Expected the proxy_keychain executable" >&2; exit 1; }
image=$(docker build --quiet - <<'EOF'
FROM debian:trixie-slim@sha256:f6b08b09a05725f9431502d3b5714f5c4576e82c1a84fa1debe0c24a7e0c3ec4
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends dbus-daemon gnome-keyring && rm -rf /var/lib/apt/lists/*
EOF
)
docker run --rm --network none --read-only --user 65534:65534 --cap-drop ALL \
  --security-opt no-new-privileges --tmpfs /tmp:nosuid,nodev,noexec,mode=1777 \
  -v "$(realpath -- "$1"):/keychain:ro" -e HOME=/tmp/rig -e XDG_RUNTIME_DIR=/tmp/runtime \
  -e RCHAT_KEYCHAIN_RIG=isolated "$image" sh -ec '
    mkdir -m 700 "$HOME" "$XDG_RUNTIME_DIR"
    exec dbus-run-session -- sh -ec "
      printf %s temporary | gnome-keyring-daemon --unlock --components=secrets
      exec /keychain
    "
  '

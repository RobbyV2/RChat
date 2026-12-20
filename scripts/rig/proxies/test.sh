#!/usr/bin/env bash
# Only the pinned release download and image pull use the host network.
set -euo pipefail
# Include the app's client by passing the Linux binary built with
# cargo build -p rchat-forwarder --example proxy_rig
# Append --load to exercise each path at 50 Mbit/s in each direction.
mount=()
if [[ "$#" -gt 0 ]]; then
  [[ -f "$1" && -x "$1" ]] || { echo "Expected the proxy_rig executable" >&2; exit 1; }
  mount=(-v "$(realpath -- "$1"):/forwarder:ro")
  if [[ "${2:-}" == --load ]]; then
    mount+=(-e RCHAT_RIG_LOAD=1)
  fi
fi
cd "$(dirname "$0")"
version=v1.25.0
arch="$(docker info --format '{{.Architecture}}')"
case "$arch" in
  x86_64|amd64) arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  *) echo "No test build for Docker architecture $arch" >&2; exit 1 ;;
esac
archive="shadowsocks-$version.$arch-unknown-linux-musl.tar.xz"
cache="${XDG_CACHE_HOME:-$HOME/.cache}/rchat-proxy-fixtures/$version"
mkdir -p "$cache"
export RCHAT_SS_ARCHIVE="$cache/$archive"
digest="$(awk -v name="$archive" '$2 == name {print $1}' SHA256SUMS)"
[[ "$digest" =~ ^[a-f0-9]{64}$ ]] || { echo "No checksum for $archive" >&2; exit 1; }
verify_fixture() {
  local got
  if command -v sha256sum >/dev/null; then
    got="$(sha256sum < "$1")"
  else
    got="$(shasum -a 256 < "$1")"
  fi
  [[ "${got%% *}" == "$digest" ]]
}
if [[ ! -s "$RCHAT_SS_ARCHIVE" ]] || ! verify_fixture "$RCHAT_SS_ARCHIVE"; then
  tmp="$(mktemp "$cache/download.XXXXXX")"
  trap 'rm -f -- "$tmp"' EXIT
  curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --retry 2 --max-time 120 "https://github.com/shadowsocks/shadowsocks-rust/releases/download/$version/$archive" -o "$tmp"
  verify_fixture "$tmp" || { echo "Wrong checksum for $archive" >&2; exit 1; }
  chmod 644 "$tmp"
  mv "$tmp" "$RCHAT_SS_ARCHIVE"
fi
docker compose --project-name "rchat-proxies-$$" run --rm --no-deps -T "${mount[@]}" proxies

#!/usr/bin/env bash
# WebRTC smoke run of a Linux build: starts it with --webrtc-smoke on a virtual display with a
# session bus, where two peer connections in the app's page exchange a message over a data
# channel and send each other camera and screen video, and exits with its verdict.
# Usage: apps/desktop/scripts/webrtc-smoke.sh <rchat binary or AppImage>
#        apps/desktop/scripts/webrtc-smoke.sh --arch <AppImage> <.deb>
# With --arch the runs happen in an Arch Linux container: first the AppImage, before
# the system has a WebKitGTK or GStreamer, so only its own libraries can serve it; then the .deb's
# binary with that system's WebKitGTK, without and with the DMA-BUF renderer.
# Needs xvfb-run and dbus-run-session, or docker and dpkg-deb for --arch.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)

if [ "${1:-}" = --arch ]; then
  appimage=$(realpath "${2:?usage: webrtc-smoke.sh --arch <AppImage> <.deb>}")
  deb=$(realpath "${3:?usage: webrtc-smoke.sh --arch <AppImage> <.deb>}")
  work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/rchat-webrtc.XXXXXXXX")
  trap 'rm -rf -- "$work"' EXIT
  mkdir "$work/deb"
  cp "$appimage" "$work/rchat.AppImage"
  dpkg-deb --extract "$deb" "$work/deb"
  chmod -R a+rX "$work"
  docker run --rm --init -v "$work:/pkg:ro" -v "$here:/scripts:ro" archlinux:latest bash -euc '
    pacman -Syu --noconfirm --needed xorg-server-xvfb xorg-xauth dbus gtk3 ttf-dejavu > /dev/null
    if pacman -Q webkit2gtk-4.1 2> /dev/null; then
      echo "The system already has a WebKitGTK" >&2
      exit 1
    fi
    if pacman -Q gstreamer 2> /dev/null; then
      echo "The system already has GStreamer" >&2
      exit 1
    fi
    /scripts/webrtc-smoke.sh /pkg/rchat.AppImage
    pacman -S --noconfirm --needed webkit2gtk-4.1 gst-plugins-good gst-plugins-bad > /dev/null
    /scripts/webrtc-smoke.sh /pkg/deb/usr/bin/rchat
    WEBKIT_DISABLE_DMABUF_RENDERER=0 /scripts/webrtc-smoke.sh /pkg/deb/usr/bin/rchat
  '
  exit
fi

app=$(realpath "${1:?usage: webrtc-smoke.sh <rchat binary or AppImage>}")
# Without FUSE the AppImage runs from a copy it unpacks, set up the same way as when mounted.
export APPIMAGE_EXTRACT_AND_RUN=1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export XDG_CONFIG_HOME=$work/config XDG_DATA_HOME=$work/data XDG_CACHE_HOME=$work/cache
export XDG_RUNTIME_DIR=$work/runtime
mkdir -m 700 "$XDG_RUNTIME_DIR"
export LIBGL_ALWAYS_SOFTWARE=true GDK_BACKEND=x11
export WEBKIT_DISABLE_DMABUF_RENDERER=${WEBKIT_DISABLE_DMABUF_RENDERER-1}
cd "$work"
timeout 240 xvfb-run -a dbus-run-session -- "$app" --webrtc-smoke > "$work/app.log" 2>&1 || true
grep -a '^WEBRTC SMOKE' "$work/app.log" || tail -n 40 "$work/app.log"
grep -aq '^WEBRTC SMOKE PASS' "$work/app.log"

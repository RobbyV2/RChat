#!/usr/bin/env bash
# linuxdeploy picks an output plugin beside its executable before its built-in
# plugin. Keep that choice local to this invocation, even on a shared builder.
set -euo pipefail
cache=${XDG_CACHE_HOME:-"$HOME/.cache"}/tauri
scratch=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/rchat-bundle.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
mkdir "$scratch/tauri"
for tool in "$cache"/AppRun-* "$cache"/linuxdeploy-*-*.AppImage; do
  [[ -f "$tool" && ${tool##*/} != linuxdeploy-plugin-* ]] || continue
  # Tauri edits the linuxdeploy ELF header. A hard link would modify the
  # shared cache as well.
  cp --reflink=auto "$tool" "$scratch/tauri/"
done
install -m 755 "$(dirname "$0")/appimage-output.sh" "$scratch/tauri/linuxdeploy-plugin-appimage.AppImage"
XDG_CACHE_HOME="$scratch" bun run tauri "$@"

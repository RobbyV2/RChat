import "../common.just"

# Desktop app (Tauri): `just src install` installs the web and WebAssembly tools.

# Run the desktop app against the Next dev server on 127.0.0.1:1430, with hot reload
desktop: deps build-wasm-dev
  cd {{DESKTOP}} && bun run tauri dev

# Usage: just src desktop-build, or just src desktop-build --bundles deb
# The Tauri beforeBuildCommand builds the wasm and the static export.
[doc("Build the desktop app bundles for this OS (release, in target/release/bundle)")]
desktop-build *args: deps
  #!/usr/bin/env bash
  set -euo pipefail
  if [ "$(uname -s)" = Linux ] && ! pkg-config --exists webkit2gtk-4.1 libsoup-3.0; then
    echo "Missing webkit2gtk-4.1 or libsoup-3.0 development files."
    echo "  Debian/Ubuntu: sudo apt install libwebkit2gtk-4.1-dev libsoup-3.0-dev librsvg2-dev"
    echo "  Arch: sudo pacman -S webkit2gtk-4.1 libsoup3 librsvg"
    exit 1
  fi
  cd "{{DESKTOP}}" && bun run tauri build {{args}}

# Debug build of the desktop app without bundles, for quick checks
desktop-debug: deps
  cd {{DESKTOP}} && bun run tauri build --debug --no-bundle

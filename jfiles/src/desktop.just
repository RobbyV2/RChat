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
  if [ "$(uname -s)" = Linux ] && ! pkg-config --exists 'webkit2gtk-4.1 >= 2.38' libsoup-3.0; then
    echo "Desktop builds need WebKitGTK 4.1 (2.38 or later) and libsoup 3 development files."
    echo "  Debian/Ubuntu: sudo apt install libwebkit2gtk-4.1-dev libsoup-3.0-dev librsvg2-dev gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-nice"
    echo "  Arch: sudo pacman -S webkit2gtk-4.1 libsoup3 librsvg gst-plugins-good gst-plugins-bad libnice"
    exit 1
  fi
  cd "{{DESKTOP}}"
  if [ "$(uname -s)" = Linux ]; then
    bash ../scripts/bundle-linux.sh build {{args}}
  else
    bun run tauri build {{args}}
  fi

# Debug build of the desktop app without bundles, for quick checks
desktop-debug: deps
  cd {{DESKTOP}} && bun run tauri build --debug --no-bundle

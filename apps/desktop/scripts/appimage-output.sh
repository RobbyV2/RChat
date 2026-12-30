#!/usr/bin/env bash
# linuxdeploy output plugin. Normalize the AppDir after GTK and GStreamer
# deploy their libraries. Tauri signs the compressed image afterwards.
set -euo pipefail
case "${1:-}" in
  --plugin-api-version) echo 0; exit ;;
  --plugin-type) echo output; exit ;;
  --appdir) test "$#" = 2 ;;
  *) exit 2 ;;
esac
plugin="${APPDIR:?Missing linuxdeploy tools}/usr/bin/linuxdeploy-plugin-appimage"
test -x "$plugin"

prepare() (
  [[ -d $1 && ! -L ${1%/} ]]
  cd -P -- "$1"
  id=io.github.robbyv2.rchat
  desktop="usr/share/applications/$id.desktop"
  icon="usr/share/icons/hicolor/256x256/apps/$id.png"
  legacy=usr/share/applications/rchat.desktop
  # Only normalize the files Tauri staged here. A symlinked directory could
  # otherwise send the in-place edit or a library replacement outside the AppDir.
  for file in "$desktop" "$legacy" "$icon" usr/bin/rchat; do
    if [[ ! -f $file || ! -s $file || $(realpath -e -- "$file") != "$PWD/$file" ]]; then
      echo "Missing or linked AppDir input: $file" >&2
      exit 1
    fi
  done
  test -x usr/bin/rchat
  test -x AppRun
  grep -Fxq 'NoDisplay=true' "$legacy"
  grep -Fxq 'Exec=rchat %u' "$desktop"
  grep -Fxq "Icon=$id" "$desktop"
  shopt -s nullglob
  for launcher in *.desktop; do
    if [[ $launcher != rchat.desktop && $launcher != "$id.desktop" ]]; then
      echo "Unexpected AppDir launcher: $launcher" >&2
      exit 1
    fi
  done

  # AppRun and desktop integrators must find one visible launcher. TryExec
  # requires a system installation. Keep the old hidden launcher under usr/.
  sed -i '/^TryExec=rchat$/d' "$desktop"
  rm -f -- rchat.desktop
  # Integrators may extract only the top-level files. Replace any links made
  # by linuxdeploy without writing through them (it may pick a small icon).
  cp -T --remove-destination "$desktop" "$id.desktop"
  cp -T --remove-destination "$icon" "$id.png"
  ln -sfT "$id.png" .DirIcon

  # Only collapse byte-identical regular aliases of a single versioned GTK
  # library. Keep links relative so they work under any mount point.
  for dir in usr/lib usr/lib64 usr/lib/*-linux-gnu; do
    [[ -d $dir && $(realpath -e -- "$dir") == "$PWD/$dir" ]] || continue
    builds=("$dir"/librsvg-2.so.2.*)
    [[ ${#builds[@]} = 1 && -f ${builds[0]} && ! -L ${builds[0]} ]] || continue
    versioned=${builds[0]##*/}
    [[ $versioned =~ ^librsvg-2\.so\.2\.[0-9]+(\.[0-9]+)*$ ]] || continue
    for alias in "$dir/librsvg-2.so.2" "$dir/librsvg-2.so"; do
      if [[ -f $alias && ! -L $alias ]] && cmp -s "$alias" "${builds[0]}"; then
        ln -sfT "$versioned" "$alias"
      fi
    done
  done
)
prepare "$2"

# RChat updates use Tauri's signed manifest. Do not inherit an unrelated
# AppImage update URL or generate zsync files from the builder's environment.
unset LDAI_UPDATE_INFORMATION UPDATE_INFORMATION LDAI_UPD_INFO UPD_INFO LDAI_GUESS_UPDATE_INFORMATION
# Use Tauri's actual output name, including its release-version override.
if [[ -n ${OUTPUT:-} ]]; then
  export LDAI_OUTPUT="$OUTPUT"
fi
if [[ ${OUTPUT:-} =~ (^|/)rchat_([^/]+)_(amd64|i386|aarch64|armhf)\.AppImage$ ]]; then
  export LINUXDEPLOY_OUTPUT_VERSION="${BASH_REMATCH[2]}"
fi
exec "$plugin" "$@"

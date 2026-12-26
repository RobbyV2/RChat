#!/usr/bin/env bash
# Smoke run of the Linux desktop app: builds a debug app with the smoke hook, runs it on a virtual
# display against a running instance, opened through an rchat:// link, and exits with its
# verdict. Saves go to a temp folder and are checked afterwards.
# Usage: apps/desktop/scripts/smoke.sh http://localhost:3000 [screenshot.png]
# With RCHAT_SMOKE_SERVER=<port> the app also runs its own server on that port, and the page
# checks that it answers and serves the web app.
# Needs python3-dbus, python3-gi and xvfb-run (and ImageMagick `import` for the screenshot), or a KDE kwin_wayland (and
# spectacle for the screenshot).
set -euo pipefail

instance=${1:?usage: smoke.sh <instance-url> [screenshot.png]}
shot=${2:-}
if ! [[ $instance =~ ^https?://[A-Za-z0-9.:-]+/?$ ]]; then
  echo "Instance must be a plain http(s) origin, got: $instance" >&2
  exit 2
fi

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
app=$root/target/debug/rchat
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

if [ "${SMOKE_SKIP_BUILD:-}" != 1 ]; then
  (cd "$here/../src-tauri" && bun run tauri build --debug --no-bundle --features smoke)
fi

{
  printf "var SMOKE_INSTANCE = '%s';\nvar SMOKE_HOLD = %s;\n" "$instance" "${SMOKE_HOLD:-3}"
  printf "var SMOKE_SERVER = %d;\n" "${RCHAT_SMOKE_SERVER:-0}"
  cat "$here/webrtc_check.js" "$here/smoke.js"
} > "$work/smoke.js"

export RCHAT_SMOKE=$work/smoke.js
export XDG_CONFIG_HOME=$work/config XDG_DATA_HOME=$work/data XDG_CACHE_HOME=$work/cache
export WEBKIT_DISABLE_DMABUF_RENDERER=1
export RCHAT_SMOKE_SAVE=$work/saves
mkdir "$RCHAT_SMOKE_SAVE"
host=${instance#*://}
link=rchat://${host%/}/

inner=$work/inner.sh
cat > "$inner" <<'INNER'
#!/usr/bin/env bash
set -u
setsid "$APP" "$LINK" &
pid=$!
trap 'kill -KILL -- "-$pid" 2> /dev/null || true' EXIT
trap 'exit 1' HUP INT TERM
if [ -n "$SHOT" ]; then
  sleep "${SMOKE_SHOT_AT:-12}"
  $GRAB "$SHOT" || echo "screenshot failed" >&2
fi
wait $pid
code=$?
# WebKit helpers finish releasing their bus names and display connections after the app exits.
while kill -0 -- "-$pid" 2> /dev/null; do sleep 0.05; done
echo $code > "$WORK/code"
exit $code
INNER
chmod +x "$inner"
export APP=$app LINK=$link SHOT=$shot WORK=$work

# Activate a test notification server only on this run's private D-Bus session.
export NOTIFICATION_WATCHER="$here/notification_watcher.py"
mkdir -p "$XDG_DATA_HOME/dbus-1/services"
cat > "$XDG_DATA_HOME/dbus-1/services/org.freedesktop.Notifications.service" <<'SERVICE'
[D-BUS Service]
Name=org.freedesktop.Notifications
Exec=/bin/sh -c 'exec /usr/bin/python3 -I "$NOTIFICATION_WATCHER"'
SERVICE

if command -v xvfb-run > /dev/null; then
  # The virtual X11 desktop uses the GTK file chooser, settings and notification portals.
  mkdir -p "$XDG_CONFIG_HOME/xdg-desktop-portal"
  printf '[preferred]\ndefault=gtk;*\n' > "$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
  export LIBGL_ALWAYS_SOFTWARE=true GDK_BACKEND=x11 GRAB="import -window root"
  timeout 120 xvfb-run -a -s "-screen 0 1280x860x24" dbus-run-session -- "$inner" || true
elif command -v kwin_wayland > /dev/null; then
  export XDG_RUNTIME_DIR=$work/runtime GDK_BACKEND=wayland GRAB="spectacle -b -n -f -o"
  mkdir -m 700 "$XDG_RUNTIME_DIR"
  unset DISPLAY
  kwin="kwin_wayland --virtual --width 1280 --height 860 --socket rchat-smoke --no-lockscreen --no-global-shortcuts"
  timeout 120 dbus-run-session -- bash -c "$kwin --exit-with-session '$inner' 2> '$work/kwin.log'" < /dev/null || true
else
  echo "Need xvfb-run or kwin_wayland for a virtual display" >&2
  exit 2
fi

code=$(cat "$work/code" 2> /dev/null || echo 1)
if [ "$code" = 0 ] && [ ! -f "$work/notification-closed" ]; then
  echo "The app did not close the clicked notification" >&2
  code=1
fi
saved=$(cd "$RCHAT_SMOKE_SAVE" && ls -A)
if [ "$code" = 0 ] && { [ "$saved" != smoke.txt ] || [ "$(cat "$RCHAT_SMOKE_SAVE/smoke.txt")" != "hello world" ]; }; then
  echo "Saves left: $saved" >&2
  code=1
fi
echo "Smoke run exit code: $code"
exit "$code"

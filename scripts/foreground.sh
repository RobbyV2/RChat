#!/usr/bin/env sh
# A foreground server stopped by the terminal's Ctrl+C has completed a preview.
# Preserve every other result, including a server that exits 130 on its own.
interrupted=false
trap 'interrupted=true' INT
"$@"
status=$?
if [ "$interrupted" = true ] && [ "$status" -eq 130 ]; then
  exit 0
fi
exit "$status"

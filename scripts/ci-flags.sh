#!/usr/bin/env bash
# Decides which heavy CI parts run, from commit message tags and pull request labels.
# Prints key=value lines for $GITHUB_OUTPUT: desktop, mobile, docker, e2e (true = run).
#
# Env: EVENT (github.event_name), REF (github.ref), MESSAGE (head commit message),
# LABELS (comma separated label names), CHANGED (files changed by a push, one per line; unset
# when unknown). Tags and labels are ignored for version tags, the schedule and manual runs.
# Known push paths select the mobile builds and the packages affected by workflow-only edits.
set -euo pipefail

desktop=true
mobile=true
docker=true
e2e=true

honored=true
case "${EVENT:-}" in schedule | workflow_dispatch) honored=false ;; esac
case "${REF:-}" in refs/tags/*) honored=false ;; esac

has() {
  local word=$1
  grep -qiF -- "[$word]" <<<"${MESSAGE:-}" && return 0
  tr ',' '\n' <<<"${LABELS:-}" | sed 's/^ *//; s/ *$//' | grep -qixF -- "$word"
}

if [ "$honored" = true ]; then
  if has 'ci light'; then desktop=false mobile=false docker=false e2e=false; fi
  if has 'skip native'; then desktop=false mobile=false; fi
  if has 'skip desktop'; then desktop=false; fi
  if has 'skip mobile'; then mobile=false; fi
  if has 'skip docker'; then docker=false; fi
  if has 'skip e2e'; then e2e=false; fi
fi

mobile_paths='^(apps/desktop/|apps/web/|assets/|crates/|proto/|Cargo\.toml$|Cargo\.lock$|package\.json$|bun\.lock$|bunfig\.toml$|\.github/workflows/(ci|mobile)\.yml$|\.github/actions/(next-cache|reuse-build)/|scripts/(ci-flags\.sh|release\.ts|build_stamp\.ts|bundle_docs\.ts|wasm_js\.ts|wasm_sw\.ts|install-wasm-tools\.sh)$)'
if [ "$honored" = true ] && [ "${EVENT:-}" = push ] && [ -n "${CHANGED:-}" ]; then
  if ! grep -qE -- "$mobile_paths" <<<"$CHANGED"; then mobile=false; fi
  # Checks and documentation run independently. Each packaging workflow builds its own targets.
  if ! grep -qvE '^\.github/workflows/(checks|desktop|docker|docs|mobile)\.yml$' <<<"$CHANGED"; then
    grep -Fxq '.github/workflows/desktop.yml' <<<"$CHANGED" || desktop=false
    grep -Fxq '.github/workflows/docker.yml' <<<"$CHANGED" || docker=false
  fi
fi

# The desktop smoke run (the e2e test) is a desktop job too.
if [ "$desktop" = false ]; then e2e=false; fi

printf 'desktop=%s\nmobile=%s\ndocker=%s\ne2e=%s\n' "$desktop" "$mobile" "$docker" "$e2e"

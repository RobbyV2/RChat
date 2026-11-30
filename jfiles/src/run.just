import "../common.just"

# Full mode (default)

# Run full-stack development (Rust proxy + Next.js dev)
dev: build-wasm-dev
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  trap 'kill 0' SIGINT
  {{DOTENVX}} bash -c 'FRONTEND_HOST=${FRONTEND_HOST:-127.0.0.1} exec bun run dev' 2>&1 | awk '{ print "[WEB] " $0; fflush() }' &
  {{DOTENVX}} bash -c 'bun deploy/peer/server.mjs --wanted && exec bun deploy/peer/server.mjs' 2>&1 | awk '{ print "[PEER] " $0; fflush() }' &
  sleep 2
  {{DOTENVX}} cargo run --bin server 2>&1 | awk '{ print "[RUST] " $0; fflush() }' &
  wait

# Usage: just src prod, just src prod rebuild, just src prod reuse
[doc("Build and run full-stack production; asks to reuse the last build when nothing changed")]
prod mode="ask": deps
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  case "{{mode}}" in ask|rebuild|reuse) ;; *) echo "Usage: just src prod [ask|rebuild|reuse]"; exit 2 ;; esac
  server_bin="{{CARGO_TARGET}}/release/server"
  stamp_file="{{CARGO_TARGET}}/release/.rchat-prod-stamp"
  tree_stamp() {
    {
      git rev-parse HEAD
      git diff HEAD --binary
      git ls-files --others --exclude-standard
      git ls-files --others --exclude-standard | git hash-object --no-filters --stdin-paths
      for f in .env .env.local .env.production .env.production.local; do
        if [ -f "$f" ]; then printf '%s\n' "$f"; git hash-object --no-filters -- "$f"; fi
      done
      env | grep -E '^(NEXT_PUBLIC_[^=]*|APP_MODE|DOCS_BUILD|PUBLIC_URL|STATIC_EXPORT|HOST|SERVER_PORT)=' | LC_ALL=C sort || true
    } | git hash-object --stdin
  }
  stamp=$(tree_stamp)
  build=1
  if [ "{{mode}}" != rebuild ] && [ -f "$stamp_file" ] && [ "$(cat "$stamp_file")" = "$stamp" ] \
    && [ -x "$server_bin" ] && [ -f apps/web/.next/standalone/apps/web/server.js ]; then
    if [ "{{mode}}" = reuse ] || [ ! -t 0 ]; then
      build=0
    else
      echo "Nothing changed since the last production build."
      read -r -p "Rebuild everything [r] or start the last build [S]? " answer
      case "$answer" in [rR]*) build=1 ;; *) build=0 ;; esac
    fi
  elif [ "{{mode}}" = reuse ]; then
    echo "The last production build is missing or out of date. Rebuilding."
  fi
  if [ "$build" = 1 ]; then
    rm -f "$stamp_file"
    "{{just_executable()}}" src build-all
    printf '%s\n' "$stamp" > "$stamp_file"
  else
    echo "Starting the last production build."
  fi
  exec "{{just_executable()}}" src start-prod

# API-only mode

# Run API-only development (Rust API server only)
api:
  cd {{ROOT}} && APP_MODE=api-only {{DOTENVX}} cargo run --bin server

# Run API server in release mode
api-release:
  cd {{ROOT}} && APP_MODE=api-only {{DOTENVX}} cargo run --bin server --release

# Frontend only

# Run Next.js dev server only
frontend: deps build-wasm-dev
  cd {{ROOT}} && APP_MODE=api-only {{DOTENVX}} bun run dev

# Run Next.js production server
frontend-prod: deps
  cd {{ROOT}} && {{DOTENVX}} bun run start

# Docs

# Usage: just src docs, just src docs 4400
[doc("Build the documentation site and preview it at http://localhost:4321/docs/")]
docs port="4321": deps
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  bun run build:docs
  echo "Docs at http://localhost:{{port}}/docs/"
  bun run --cwd docs preview --host 127.0.0.1 --port {{port}}

# Static mode: frontend only, with a remote api-only server

# Usage: just src static https://api.example.com
[doc("Preview the static build locally against a remote API")]
static api_url: deps build-wasm
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  STATIC_EXPORT=true NEXT_PUBLIC_API_URL={{api_url}} bun run build
  cp apps/web/out/index.html apps/web/out/404.html
  echo "Serving apps/web/out/ at http://localhost:{{env_var_or_default('PORT', '3001')}} (API: {{api_url}})"
  bunx serve apps/web/out -l {{env_var_or_default('PORT', '3001')}} -s

# Run production (assumes already built)
start-prod: deps
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  if [ ! -x "{{CARGO_TARGET}}/release/server" ] || [ ! -f apps/web/.next/standalone/apps/web/server.js ]; then
    echo "Run just src build-all to build the production server and frontend." >&2
    exit 1
  fi
  trap 'kill 0' SIGINT
  {{DOTENVX}} bash -c 'HOSTNAME=${FRONTEND_HOST:-127.0.0.1} exec bun ./apps/web/.next/standalone/apps/web/server.js' 2>&1 | awk '{ print "[WEB] " $0; fflush() }' &
  {{DOTENVX}} bash -c 'bun deploy/peer/server.mjs --wanted && exec bun deploy/peer/server.mjs' 2>&1 | awk '{ print "[PEER] " $0; fflush() }' &
  sleep 2
  {{DOTENVX}} "{{CARGO_TARGET}}/release/server" 2>&1 | awk '{ print "[RUST] " $0; fflush() }' &
  wait

# Serve the client-only app with SPA fallback
client: deps build-client
  cd {{ROOT}} && bunx serve apps/web/out -s -l "${PORT:-3000}"

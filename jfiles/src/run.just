import "../common.just"

# Full mode (default)

# Run full-stack development (Rust proxy + Next.js dev)
[continue]
dev: build-wasm-dev
  cd {{ROOT}} && exec bun scripts/full_stack.ts dev

# Usage: just src prod, just src prod rebuild
[doc("Build what changed and run full-stack production; rebuild builds everything again")]
[continue]
prod mode="auto": deps
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  case "{{mode}}" in auto|ask|reuse) ;; rebuild) export RCHAT_REBUILD=1 ;; *) echo "Usage: just src prod [rebuild]"; exit 2 ;; esac
  "{{just_executable()}}" src build-all
  exec "{{just_executable()}}" src start-prod

# API-only mode

# Run API-only development (Rust API server only)
[continue]
api: deps
  cd {{ROOT}} && APP_MODE=api-only exec bun scripts/full_stack.ts api

# Run API server in release mode
[continue]
api-release: deps
  cd {{ROOT}} && APP_MODE=api-only exec bun scripts/full_stack.ts api-release

# Frontend only

# Run Next.js dev server only
[continue]
frontend: deps build-wasm-dev
  cd {{ROOT}} && APP_MODE=api-only exec bun scripts/full_stack.ts frontend

# Run Next.js production server
[continue]
frontend-prod: deps
  cd {{ROOT}} && exec bun scripts/full_stack.ts frontend-prod

# Docs

# Usage: just src docs, just src docs 4400
[doc("Build the documentation site and preview it at http://localhost:4321/docs/")]
[continue]
docs port="4321": deps
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  "{{just_executable()}}" src build-docs
  echo "Docs at http://localhost:{{port}}/docs/"
  cd docs
  ASTRO_TELEMETRY_DISABLED=1 exec sh "{{ROOT}}/scripts/foreground.sh" bun --bun astro preview --ignore-lock --host 127.0.0.1 --port {{port}}

# Static mode: frontend only, with a remote api-only server

# Usage: just src static https://api.example.com
[doc("Preview the static build locally against a remote API")]
[continue]
static api_url: (build-static api_url)
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  echo "Serving apps/web/out/ at http://localhost:{{env_var_or_default('PORT', '3001')}} (API: {{api_url}})"
  exec sh scripts/foreground.sh bunx --no-install vite preview apps/web --outDir out --host "${FRONTEND_HOST:-${HOST:-0.0.0.0}}" --port "${PORT:-3001}" --strictPort

# Run production (assumes already built)
[continue]
start-prod: deps
  #!/usr/bin/env bash
  set -euo pipefail
  cd "{{ROOT}}"
  if [ ! -x "{{CARGO_TARGET}}/release/server" ] || [ ! -f apps/web/.next/standalone/apps/web/server.js ]; then
    echo "Run just src build-all to build the production server and frontend." >&2
    exit 1
  fi
  exec bun scripts/full_stack.ts prod "{{CARGO_TARGET}}/release/server"

# Serve the client-only app with SPA fallback
[continue]
client: build-client
  cd {{ROOT}} && exec sh scripts/foreground.sh bunx --no-install vite preview apps/web --outDir out --host "${FRONTEND_HOST:-${HOST:-0.0.0.0}}" --port "${PORT:-3000}" --strictPort

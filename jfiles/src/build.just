import "../common.just"

# Build Rust server for production
build:
  cd {{ROOT}} && cargo build --release

# Build WASM module (release)
build-wasm: deps
  cd {{ROOT}} && {{STAMP}} wasm {{WASM_IN}} --out apps/web/public/wasm -- 'wasm-pack build crates/wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release && wasm-pack build crates/picture-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release && wasm-pack build crates/automation-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release && wasm-pack build crates/e2ee-wasm --mode no-install --target web --out-dir ../../apps/web/public/wasm --release && bun scripts/wasm_opt.ts && bun scripts/wasm_js.ts'

# Build WASM module (dev, faster)
build-wasm-dev: deps
  cd {{ROOT}} && {{STAMP}} wasm-dev {{WASM_IN}} --out apps/web/public/wasm -- 'bun scripts/wasm_dev.ts && bun scripts/wasm_js.ts --dev'

# Rebuild the committed proof-of-work solver (apps/web/public/pow) and its source hash
pow-wasm:
  cd {{ROOT}} && {{STAMP}} pow-wasm --in crates/pow crates/pow-wasm Cargo.toml Cargo.lock --out apps/web/public/pow -- 'sh crates/pow-wasm/build.sh'

# Build the documentation site into docs/dist (the server serves it at /docs)
build-docs: deps
  cd {{ROOT}} && {{STAMP}} docs {{DOCS_IN}} --out docs/dist -- 'bun run build:docs'
  @echo "Docs in {{ROOT}}/docs/dist. A running server serves them at http://localhost:${SERVER_PORT:-3000}/docs/."

# Refresh docs/generated (the REST API and command line descriptions) from the server's code
docs-refs:
  cd {{ROOT}} && RCHAT_DOCS_WRITE=1 cargo test --workspace {{DESKTOP_CRATES}} -- the_docs_site_has_the_current

# Build the API server binary
build-api:
  cd {{ROOT}} && cargo build --release --bin server

# Build Next.js for production (standalone)
build-frontend: deps build-wasm
  cd {{ROOT}} && {{STAMP}} frontend {{WEB_IN}} --out apps/web/.next/BUILD_ID apps/web/.next/standalone/apps/web/server.js -- 'bun run build && cd apps/web && rm -rf .next/standalone/apps/web/.next/static .next/standalone/apps/web/public && cp -r .next/static .next/standalone/apps/web/.next/static && cp -r public .next/standalone/apps/web/public'

# Usage: just src build-static https://api.example.com
[doc("Build the static frontend baked with a remote API URL (for an api-only server)")]
build-static api_url: deps build-wasm
  cd {{ROOT}} && {{STAMP}} static {{WEB_IN}} --in docs scripts/bundle_docs.ts --out apps/web/out/index.html apps/web/out/404.html -- 'STATIC_EXPORT=true NEXT_PUBLIC_API_URL={{api_url}} bun run build && cp apps/web/out/index.html apps/web/out/404.html && {{DOTENVX}} bun scripts/bundle_docs.ts'
  @echo "Static site in {{WEB}}/out (API: {{api_url}}); serve it on any static host."

# Build the client-only app for a static host
build-client: deps build-wasm
  cd {{ROOT}} && {{STAMP}} client {{WEB_IN}} --in docs scripts/bundle_docs.ts --out apps/web/out/index.html apps/web/out/404.html -- 'STATIC_EXPORT=true NEXT_PUBLIC_CLIENT_ONLY=true bun run build && cp apps/web/out/index.html apps/web/out/404.html && {{DOTENVX}} bun scripts/bundle_docs.ts'

# Build everything for production (full mode); DOCS_BUILD=off skips the docs
build-all: build-wasm build-api build-frontend
  cd {{ROOT}} && {{DOTENVX}} bash -c 'if [ "${DOCS_BUILD:-on}" != off ]; then {{STAMP}} docs {{DOCS_IN}} --out docs/dist -- "bun run build:docs"; fi'
  @echo ""
  @echo "Production build complete!"
  @echo "  API binary:  {{CARGO_TARGET}}/release/server"
  @echo "  WASM:        {{WEB}}/public/wasm/"
  @echo "  Frontend:    {{WEB}}/.next/standalone/"
  @echo "  Docs:        {{ROOT}}/docs/dist/"
  @echo ""
  @echo "Run with: just src start-prod"

# Check Rust code without building
check:
  cd {{ROOT}} && cargo check

# Run every check a commit needs (formatting, lints, types, all tests, build)
gates: deps build-wasm
  cd {{ROOT}} && cargo fmt --all --check
  cd {{ROOT}} && cargo clippy --workspace {{DESKTOP_CRATES}} --all-targets -- -D warnings
  cd {{ROOT}} && bunx @taplo/cli@0.7.0 fmt --check $(git ls-files '*.toml')
  cd {{ROOT}} && bunx eslint .
  cd {{ROOT}} && bunx tsc --noEmit --incremental false -p apps/web
  cd {{ROOT}} && bunx prettier --check "**/*.{ts,tsx,js,jsx,json,md,mjs}" {{PRETTIER_IGNORES}}
  cd {{ROOT}} && cargo test --workspace {{DESKTOP_CRATES}}
  cd {{ROOT}} && bun test scripts
  cd {{ROOT}} && bun run test:ui
  cd {{ROOT}} && bun run build

# Format and lint all code
fmt: deps
  cd {{ROOT}} && cargo clippy --workspace {{DESKTOP_CRATES}} --all-targets --fix --allow-dirty -- -D warnings
  cd {{ROOT}} && cargo fmt --all
  cd {{ROOT}} && bunx @taplo/cli@0.7.0 fmt $(git ls-files '*.toml')
  cd {{ROOT}} && bunx eslint . --fix
  cd {{ROOT}} && bunx prettier --write "**/*.{ts,tsx,js,jsx,json,md,mjs}" {{PRETTIER_IGNORES}}

# Check formatting and linting without changes
fmt-check: deps
  cd {{ROOT}} && cargo fmt --check --all
  cd {{ROOT}} && cargo clippy --workspace {{DESKTOP_CRATES}} --all-targets -- -D warnings
  cd {{ROOT}} && bunx @taplo/cli@0.7.0 fmt --check $(git ls-files '*.toml')
  cd {{ROOT}} && bunx eslint .
  cd {{ROOT}} && bunx prettier --check "**/*.{ts,tsx,js,jsx,json,md,mjs}" {{PRETTIER_IGNORES}}

# Format Rust only
fmt-rust:
  cd {{ROOT}} && cargo clippy --workspace {{DESKTOP_CRATES}} --all-targets --fix --allow-dirty -- -D warnings
  cd {{ROOT}} && cargo fmt --all
  cd {{ROOT}} && bunx @taplo/cli@0.7.0 fmt $(git ls-files '*.toml')

# Format TypeScript/frontend only
fmt-ts: deps
  cd {{ROOT}} && bunx eslint . --fix
  cd {{ROOT}} && bunx prettier --write "**/*.{ts,tsx,js,jsx,json,md,mjs}" {{PRETTIER_IGNORES}}

# Build Docker image
docker:
  cd {{ROOT}} && docker build -t rchat .

# Run Docker container
docker-run:
  cd {{ROOT}} && docker compose up

# Run Docker container (detached)
docker-up:
  cd {{ROOT}} && docker compose up -d

# Stop Docker container
docker-down:
  cd {{ROOT}} && docker compose down

# Clean build artifacts
clean:
  cd {{ROOT}} && cargo clean
  cd {{WEB}} && rm -rf .next out public/wasm
  cd {{ROOT}} && rm -rf node_modules/.cache

# Refresh the bundled public STUN list (assets/stun_servers.json) from always-online-stun
refresh-stun:
  cd {{ROOT}} && bun assets/refresh_stun.ts

# Refresh the bundled Public Suffix List (crates/fed/data/public_suffix_list.dat) from publicsuffix.org
refresh-psl:
  cd {{ROOT}} && bun scripts/refresh_psl.ts

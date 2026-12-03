ROOT := `git rev-parse --show-toplevel`
WEB := ROOT / "apps/web"
DESKTOP := ROOT / "apps/desktop/src-tauri"
DOTENVX := "bunx dotenvx run --convention=nextjs --quiet --"
CARGO_TARGET := env_var_or_default("CARGO_TARGET_DIR", ROOT / "target")
PRETTIER_IGNORES := "--ignore-path .gitignore --ignore-path .prettierignore --ignore-path \"$(git rev-parse --git-common-dir)/info/exclude\""
DESKTOP_CRATES := "--exclude rchat-desktop --exclude tauri-plugin-rchat-share"
# Builds go through scripts/build_stamp.ts: a build whose inputs and outputs did not change is
# skipped. RCHAT_REBUILD=1 always builds.
STAMP := "bun scripts/build_stamp.ts"
WASM_IN := "--in crates Cargo.toml Cargo.lock package.json bun.lock scripts/wasm_opt.ts scripts/wasm_js.ts scripts/wasm_dev.ts"
WEB_IN := "--in apps/web package.json bun.lock --file apps/web/public/wasm .env .env.local .env.production .env.production.local --env NEXT_PUBLIC_* APP_MODE PUBLIC_URL"
DOCS_IN := "--in docs package.json bun.lock --env PUBLIC_URL"

# Install the JS dependencies (fast when nothing changed)
[private]
deps:
  cd {{ROOT}} && bun install

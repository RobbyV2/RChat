ROOT := `git rev-parse --show-toplevel`
WEB := ROOT / "apps/web"
DESKTOP := ROOT / "apps/desktop/src-tauri"
DOTENVX := "bunx dotenvx run --convention=nextjs --quiet --"
CARGO_TARGET := env_var_or_default("CARGO_TARGET_DIR", ROOT / "target")
PRETTIER_IGNORES := "--ignore-path .gitignore --ignore-path .prettierignore --ignore-path \"$(git rev-parse --git-common-dir)/info/exclude\""
DESKTOP_CRATES := "--exclude rchat-desktop --exclude tauri-plugin-rchat-share"
# Builds go through scripts/build_stamp.ts: a build whose inputs and outputs did not change is
# skipped. RCHAT_REBUILD=1 always builds. The wasm and docs builds are defined in that script.
STAMP := "bun scripts/build_stamp.ts"
WEB_IN := "--in apps/web package.json bun.lock scripts/prepare_next_standalone.ts --file apps/web/public/wasm .env .env.local .env.production .env.production.local --env NEXT_PUBLIC_* APP_MODE PUBLIC_URL"

# Install the JS dependencies (fast when nothing changed)
[private]
deps:
  cd {{ROOT}} && bun install

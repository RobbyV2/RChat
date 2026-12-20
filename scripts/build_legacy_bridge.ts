import { cpSync, mkdirSync, rmSync } from 'node:fs'
import { join, resolve } from 'node:path'

// Rebuild the previous Bun process only for migration tests.
// Usage: bun scripts/build_legacy_bridge.ts <outdir>. Run `bun run build:wasm` first.

const root = resolve(import.meta.dir, '..')
const out = resolve(process.argv[2] ?? join(root, 'apps/web/.bridge'))
const lib = join(root, 'apps/web/app/lib/p2p/bridge')

rmSync(out, { recursive: true, force: true })
mkdirSync(join(out, 'wasm'), { recursive: true })
const built = await Bun.build({
  entrypoints: [join(root, 'scripts/fixtures/legacy_bridge.ts')],
  outdir: out,
  target: 'bun',
  naming: 'main.js',
  plugins: [
    {
      name: 'bridge-sqlite',
      setup(build) {
        build.onResolve({ filter: /^better-sqlite3$/ }, () => ({ path: join(lib, 'sqlite.ts') }))
      },
    },
  ],
})
if (!built.success) {
  for (const log of built.logs) console.error(log)
  process.exit(1)
}
for (const file of [
  'rchat_wasm.js',
  'rchat_wasm_bg.wasm',
  'rchat_wasm_js.js',
  'rchat_crypto_wasm.js',
  'rchat_crypto_wasm_bg.wasm',
  'rchat_crypto_wasm_js.js',
  'rchat_p2p_wasm.js',
  'rchat_p2p_wasm_bg.wasm',
])
  cpSync(join(root, 'apps/web/public/wasm', file), join(out, 'wasm', file))
console.log(out)

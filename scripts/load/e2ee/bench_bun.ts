// The client's MLS steps in bun, at each size under <dir>. Run after `bun run build:wasm` and
// `cargo bench -p rchat-e2ee --bench mls -- fixtures <dir>`:
// bun scripts/load/e2ee/bench_bun.ts <dir> [--json <file>]
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { E2EE_MODULE, type E2eeWasm } from '../../../apps/web/app/lib/e2ee/wasm'
import { load } from '../lib'
import { steps, table, type Manifest, type Result } from './steps'

const [dir, flag, jsonOut] = process.argv.slice(2)
if (!dir || (flag && (flag !== '--json' || !jsonOut))) {
  console.error('Usage: bun scripts/load/e2ee/bench_bun.ts <dir> [--json <file>]')
  process.exit(2)
}
const root = join(fileURLToPath(new URL('.', import.meta.url)), '../../..')
const built = (file: string) => join(root, 'apps/web/public/wasm', file)
const wasm = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
  initSync: (init: { module: Uint8Array }) => unknown
}
wasm.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })

const sizes = readdirSync(dir)
  .filter(d => /^\d+$/.test(d))
  .map(Number)
  .sort((a, b) => a - b)
const results: [number, Result][] = []
const loads: Record<number, string[]> = {}
for (const n of sizes) {
  const at = join(dir, String(n))
  const manifest = JSON.parse(readFileSync(join(at, 'manifest.json'), 'utf8')) as Manifest
  const before = load()
  results.push([n, await steps(wasm, manifest, async f => readFileSync(join(at, f)))])
  loads[n] = [before, load()]
  console.error(`${n} leaves done, ${load()}`)
}
console.log(`bun ${Bun.version}`)
console.log(table(results))
if (jsonOut)
  writeFileSync(
    jsonOut,
    JSON.stringify({ runtime: `bun ${Bun.version}`, loads, results: Object.fromEntries(results) })
  )

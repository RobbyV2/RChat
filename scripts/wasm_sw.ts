// Builds the crypto module for the push worker as classic scripts in apps/web/public/wasm:
// rchat_crypto_sw.js carries the WebAssembly build inside it, and loads rchat_crypto_sw_js.js, the
// JavaScript build of the same module, where WebAssembly cannot run. Either sets
// `self.rchatCrypto.load()`, which answers the module's `Decapsulator`. Runs after wasm_js.ts
// (`bun run build:wasm`).
import { readFileSync } from 'node:fs'
import { join, resolve } from 'node:path'
import { writeWasmOutput } from './wasm_js'

const root = resolve(import.meta.dir, '..')
const out = join(root, 'apps', 'web', 'public', 'wasm')
const NAME = 'rchat_crypto_wasm'
export const WORKER_MODULES = { wasm: 'rchat_crypto_sw.js', js: 'rchat_crypto_sw_js.js' } as const

const ENTRIES = {
  wasm: `
import init, { Decapsulator } from 'crypto-module'
import { probeWasm } from 'capabilities'
import bytes from 'crypto-bytes'
let loaded
if (probeWasm())
  self.rchatCrypto = {
    load: () =>
      (loaded ??= init({ module_or_path: Uint8Array.from(atob(bytes), c => c.charCodeAt(0)) }).then(
        () => ({ Decapsulator })
      )),
  }
else importScripts('wasm/${WORKER_MODULES.js}')
`,
  js: `
import { Decapsulator } from 'crypto-module'
self.rchatCrypto = { load: async () => ({ Decapsulator }) }
`,
}

const bundle = async (form: keyof typeof ENTRIES) => {
  const modules: Record<string, string> = {
    'crypto-module': join(out, form === 'wasm' ? `${NAME}.js` : `${NAME}_js.js`),
    capabilities: join(root, 'apps', 'web', 'app', 'lib', 'capabilities.ts'),
  }
  const built = await Bun.build({
    entrypoints: ['entry.js'],
    target: 'browser',
    format: 'iife',
    minify: true,
    // The glue's default module URL, which these scripts never use, needs a classic form.
    define: { 'import.meta.url': 'self.location.href' },
    plugins: [
      {
        name: 'worker-crypto',
        setup(build) {
          build.onResolve({ filter: /^entry\.js$/ }, () => ({ path: 'entry.js', namespace: 'sw' }))
          build.onResolve({ filter: /^crypto-bytes$/ }, () => ({
            path: 'crypto-bytes',
            namespace: 'sw',
          }))
          build.onResolve({ filter: /^(crypto-module|capabilities)$/ }, args => ({
            path: modules[args.path],
          }))
          build.onLoad({ filter: /^entry\.js$/, namespace: 'sw' }, () => ({
            contents: ENTRIES[form],
            loader: 'js',
          }))
          build.onLoad({ filter: /^crypto-bytes$/, namespace: 'sw' }, () => ({
            contents: `export default ${JSON.stringify(
              readFileSync(join(out, `${NAME}_bg.wasm`)).toString('base64')
            )}`,
            loader: 'js',
          }))
        },
      },
    ],
  })
  if (!built.success)
    throw new AggregateError(built.logs, `the ${form} worker module did not build`)
  const code = await built.outputs[0].text()
  if (code.includes('import.meta'))
    throw new Error(`the ${form} worker module is not a classic script`)
  const file = join(out, WORKER_MODULES[form])
  await writeWasmOutput(file, code)
  console.log(`wrote ${file}`)
}

if (import.meta.main) for (const form of ['wasm', 'js'] as const) await bundle(form)

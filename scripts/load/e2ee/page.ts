// The page `bench_chrome.ts` serves: runs `steps` at one size in the browser.
import { E2EE_MODULE, type E2eeWasm } from '../../../apps/web/app/lib/e2ee/wasm'
import { steps, type Manifest } from './steps'

const fetched = async (path: string) => {
  const res = await fetch(path)
  if (!res.ok) throw new Error(`${path}: ${res.status}`)
  return res
}

const start = async () => {
  const path = `/wasm/${E2EE_MODULE}`
  const wasm = (await import(/* @vite-ignore */ `${path}.js`)) as E2eeWasm
  await wasm.default({ module_or_path: `${path}_bg.wasm` })
  return wasm
}

let loaded: Promise<E2eeWasm> | null = null

Object.assign(window, {
  bench: async (n: number) => {
    const wasm = await (loaded ??= start())
    const manifest = (await (await fetched(`/fixtures/${n}/manifest.json`)).json()) as Manifest
    return steps(
      wasm,
      manifest,
      async f => new Uint8Array(await (await fetched(`/fixtures/${n}/${f}`)).arrayBuffer())
    )
  },
})

// The end-to-end encryption protocol (`crates/e2ee`), in its own module (`crates/e2ee-wasm`)
// that a device loads when it first needs it. It has no JavaScript build: a device that cannot
// run WebAssembly has no encryption.
import { probeWasm } from '../capabilities'
import { rulesBase } from '../perms_load'

export const E2EE_MODULE = 'rchat_e2ee_wasm'
export const NO_E2EE = 'Encryption unavailable on this device'

export interface E2eeWasm {
  default: (init: { module_or_path: string }) => Promise<unknown>
  e2ee_version: () => string
}

// The built module under `from`, started.
export const e2eeModule =
  (from: string, wasm = probeWasm) =>
  async (): Promise<E2eeWasm> => {
    if (!wasm()) throw new Error(NO_E2EE)
    const path = `${from}/${E2EE_MODULE}`
    const built = (await import(
      /* webpackIgnore: true */ /* turbopackIgnore: true */ `${path}.js`
    )) as E2eeWasm
    await built.default({ module_or_path: `${path}_bg.wasm` })
    return built
  }

let loading: Promise<E2eeWasm> | null = null

// The module, loaded once. A failed load rejects, and a later call tries again.
export const loadE2ee = (
  load: () => Promise<E2eeWasm> = e2eeModule(rulesBase())
): Promise<E2eeWasm> =>
  (loading ??= load().catch((e: unknown) => {
    loading = null
    throw e
  }))

export const unloadE2ee = () => {
  loading = null
}

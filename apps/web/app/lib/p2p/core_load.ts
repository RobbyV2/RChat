// The P2P core (`crates/p2p`), in its own module (`crates/p2p-wasm`) that a device loads when
// an account first uses P2P. It has no JavaScript build: a device that cannot run WebAssembly
// has no P2P.
import { probeWasm, unavailable } from '../capabilities'
import { rulesBase } from '../perms_load'

export const P2P_MODULE = 'rchat_p2p_wasm'
export const NO_P2P = unavailable('P2P needs WebAssembly, which is turned off here.')

export interface P2pModule {
  p2pVersion(): string
  limitFit(name: string, value: number): number | undefined
}

type Built = P2pModule & { default: (init: { module_or_path: string }) => Promise<unknown> }

// The built module under `from`, started.
export const p2pModule =
  (from: string, wasm = probeWasm) =>
  async (): Promise<P2pModule> => {
    if (!wasm()) throw new Error(NO_P2P)
    const path = `${from}/${P2P_MODULE}`
    const built = (await import(
      /* webpackIgnore: true */ /* turbopackIgnore: true */ `${path}.js`
    )) as Built
    await built.default({ module_or_path: `${path}_bg.wasm` })
    return built
  }

let mod: P2pModule | null = null
let loading: Promise<void> | null = null

// Resolves once the core is loaded. A failed load rejects, and a later call tries again.
export const ready = (load: () => Promise<P2pModule> = p2pModule(rulesBase())): Promise<void> =>
  (loading ??= load().then(
    loadedModule => {
      mod = loadedModule
    },
    (e: unknown) => {
      loading = null
      throw e
    }
  ))

export const loaded = () => mod !== null

export const unload = () => {
  mod = null
  loading = null
}

// The loaded module. Everything of the core needs it loaded first.
export const core = (): P2pModule => {
  if (!mod) throw new Error(NO_P2P)
  return mod
}

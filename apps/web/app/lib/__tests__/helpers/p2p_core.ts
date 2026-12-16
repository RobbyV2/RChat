import { readFileSync } from 'node:fs'
import { loaded, P2P_MODULE, ready, type P2pModule } from '../../p2p/core_load'
import { built } from './perms'

export const p2pWasm = async (): Promise<P2pModule> => {
  const mod = (await import(built(`${P2P_MODULE}.js`))) as P2pModule & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  mod.initSync({ module: readFileSync(built(`${P2P_MODULE}_bg.wasm`)) })
  return mod
}

// For scripts that run outside the test runner: loads the core unless it is in already.
export const ensureP2pCore = async () => {
  if (!loaded()) await ready(p2pWasm)
}

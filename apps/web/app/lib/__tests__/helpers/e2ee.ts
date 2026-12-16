import { readFileSync } from 'node:fs'
import { E2EE_MODULE, type E2eeWasm } from '../../e2ee/wasm'
import { built } from './perms'

// The encryption module as tests load it: the built module, started from its bytes.
export const e2eeWasm = async (): Promise<E2eeWasm> => {
  const mod = (await import(built(`${E2EE_MODULE}.js`))) as E2eeWasm & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  mod.initSync({ module: readFileSync(built(`${E2EE_MODULE}_bg.wasm`)) })
  return mod
}

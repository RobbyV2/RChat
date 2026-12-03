import { readFileSync } from 'node:fs'
import { PHOTO_MODULE, type PhotoModule } from '../../photo_details'
import { built } from './perms'

export const photoWasm = async (): Promise<PhotoModule> => {
  const mod = (await import(built(`${PHOTO_MODULE}.js`))) as PhotoModule & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  mod.initSync({ module: readFileSync(built(`${PHOTO_MODULE}_bg.wasm`)) })
  return mod
}

export const photoJs = async (): Promise<PhotoModule> =>
  (await import(built(`${PHOTO_MODULE}_js.js`))) as PhotoModule

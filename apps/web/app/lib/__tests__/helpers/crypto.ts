import { readFileSync } from 'node:fs'
import { CRYPTO_MODULE, loaded, ready, type CryptoModule } from '../../crypto/load'
import { built } from './perms'

export const cryptoWasm = async (): Promise<CryptoModule> => {
  const mod = (await import(built(`${CRYPTO_MODULE}.js`))) as CryptoModule & {
    initSync: (init: { module: Uint8Array }) => unknown
  }
  mod.initSync({ module: readFileSync(built(`${CRYPTO_MODULE}_bg.wasm`)) })
  return mod
}

export const cryptoJs = async (): Promise<CryptoModule> =>
  (await import(built(`${CRYPTO_MODULE}_js.js`))) as CryptoModule

// For scripts that run outside the test runner: loads the crypto module unless it is in already.
export const ensureCrypto = async () => {
  if (!loaded()) await ready(cryptoWasm)
}

// Hashes and MACs, through the crypto module.
import { roles, type Bytes } from './load'
import { HASH, type HashName } from './suite'

export const digest = (hash: HashName, data: Uint8Array): Bytes => roles().digest(HASH[hash], data)

export const sha256 = (data: Uint8Array) => digest('sha256', data)
export const sha384 = (data: Uint8Array) => digest('sha384', data)
export const sha512 = (data: Uint8Array) => digest('sha512', data)

export const hmac = (hash: HashName, key: Uint8Array, data: Uint8Array): Bytes =>
  roles().hmac(HASH[hash], key, data)

export interface Parts {
  update(data: Uint8Array): Parts
  digest(): Bytes
}

// SHA-256 of data that arrives in parts. `digest` ends it; every one started must be ended.
export const sha256Parts = (): Parts => {
  const stream = new (roles().Sha256)()
  const parts: Parts = {
    update(data) {
      stream.update(data)
      return parts
    },
    digest: () => stream.finish(),
  }
  return parts
}

// Key derivation, through the crypto module.
import { roles, type Bytes } from './load'
import { HASH, type HashName } from './suite'

export const hkdf = (
  hash: HashName,
  ikm: Uint8Array,
  salt: Uint8Array,
  info: Uint8Array,
  len: number
): Bytes => roles().hkdf(HASH[hash], ikm, salt, info, len)

export const hkdfExtract = (hash: HashName, salt: Uint8Array, ikm: Uint8Array): Bytes =>
  roles().hkdfExtract(HASH[hash], salt, ikm)

export const hkdfExpand = (hash: HashName, prk: Uint8Array, info: Uint8Array, len: number): Bytes =>
  roles().hkdfExpand(HASH[hash], prk, info, len)

// The seed of one role, from a 32-byte seed that serves several.
export const roleSeed = (seed: Uint8Array, label: string): Bytes => roles().roleSeed(seed, label)

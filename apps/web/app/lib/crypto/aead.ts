// Authenticated encryption under a 32-byte key, through the crypto module.
import { roles, type Bytes } from './load'
import { AEAD, isRefused, stepped, type AeadName } from './suite'

export const seal = (
  cipher: AeadName,
  key: Uint8Array,
  nonce: Uint8Array,
  aad: Uint8Array,
  plain: Uint8Array
): Bytes => roles().aeadSeal(AEAD[cipher], key, nonce, aad, plain)

// The plaintext, or null when the bytes do not open under this key, nonce and associated data.
export const open = (
  cipher: AeadName,
  key: Uint8Array,
  nonce: Uint8Array,
  aad: Uint8Array,
  sealed: Uint8Array
): Bytes | null => {
  const out = stepped(() => roles().aeadOpen(AEAD[cipher], key, nonce, aad, sealed))
  if (!isRefused(out)) return out
  if (out.refused === 'invalid') return null
  throw new Error(out.refused)
}

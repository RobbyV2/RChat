// Key encapsulation and sealing to a public key, through the crypto module. Keys, ciphertexts
// and sealed bytes start with their suite id.
import { roles, type Bytes, type Decapsulator } from './load'
import { isRefused, stepped, type Refusal, type SuiteId } from './suite'

const SECRET_LEN = 32

// The key of a 32-byte seed. `free` it when it is no longer held.
export const decapsulator = (suite: SuiteId, seed: Uint8Array): Decapsulator =>
  new (roles().Decapsulator)(suite, seed)

// A key for one exchange, whose seed stays in the module.
export const ephemeral = (suite: SuiteId): Decapsulator => roles().Decapsulator.ephemeral(suite)

export interface Sent {
  secret: Bytes
  ciphertext: Bytes
}

// A fresh secret and the ciphertext that carries it to the key's holder.
export const encapsulate = (publicKey: Uint8Array): Sent | { refused: Refusal } => {
  const out = stepped(() => roles().encapsulate(publicKey))
  return isRefused(out)
    ? out
    : { secret: out.slice(0, SECRET_LEN), ciphertext: out.slice(SECRET_LEN) }
}

// The secret a ciphertext carries, or why the key gives none.
export const decapsulate = (
  key: Decapsulator,
  ciphertext: Uint8Array
): Bytes | { refused: Refusal } => stepped(() => key.decapsulate(ciphertext))

export const hpkeSeal = (
  publicKey: Uint8Array,
  info: Uint8Array,
  aad: Uint8Array,
  plain: Uint8Array
): Bytes | { refused: Refusal } => stepped(() => roles().hpkeSeal(publicKey, info, aad, plain))

export const hpkeOpen = (
  key: Decapsulator,
  info: Uint8Array,
  aad: Uint8Array,
  sealed: Uint8Array
): Bytes | { refused: Refusal } => stepped(() => key.hpkeOpen(info, aad, sealed))

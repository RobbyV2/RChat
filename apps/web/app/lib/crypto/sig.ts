// Signatures and pinned identities, through the crypto module. Keys and signatures start with
// their suite id.
import { roles, type Bytes, type Signer } from './load'
import { REFUSALS, SUITE, isRefused, stepped, type Refusal, type SuiteId } from './suite'

const proof: unique symbol = Symbol('verified')

// Proof that a signature verified under `suite`. Only the checks of this file make one.
export interface Verified {
  readonly [proof]: true
  readonly suite: number
}

export type Check =
  | { readonly ok: true; readonly verified: Verified }
  | { readonly ok: false; readonly reason: Refusal }

const checked = (code: number, sig: Uint8Array): Check =>
  code === 0
    ? { ok: true, verified: { [proof]: true, suite: sig[0] } }
    : { ok: false, reason: REFUSALS[code - 1] ?? 'invalid' }

// The signing key of a 32-byte seed. `free` it when it is no longer held.
export const signer = (suite: SuiteId, seed: Uint8Array): Signer =>
  new (roles().Signer)(suite, seed)

// Whether the bytes are a verifying key of the suite they name.
export const keyOk = (publicKey: Uint8Array): boolean => roles().keyOk(publicKey) === 0

export const verify = (publicKey: Uint8Array, msg: Uint8Array, sig: Uint8Array): Check =>
  checked(roles().verify(publicKey, msg, sig), sig)

// A signature checked only under a key of `suite`: a context whose keys are all of one suite
// refuses a key of another as a downgrade.
export const verifyUnder = (
  suite: SuiteId,
  publicKey: Uint8Array,
  msg: Uint8Array,
  sig: Uint8Array
): Check =>
  publicKey[0] === suite ? verify(publicKey, msg, sig) : { ok: false, reason: 'downgrade' }

// A classical signature under the cofactor rule of room events.
export const verifyCofactored = (publicKey: Uint8Array, msg: Uint8Array, sig: Uint8Array): Check =>
  checked(roles().verifyCofactored(publicKey, msg, sig), sig)

// A bare Ed25519 key or signature as the classical suite's object.
export const classical = (raw: Uint8Array): Bytes => {
  const out = new Uint8Array(raw.length + 1)
  out[0] = SUITE.c1
  out.set(raw, 1)
  return out
}

// An identity as one context pinned it: the bytes are what the context stores. Once a context
// holds an identity's hybrid key, a classical signature under it is refused as a downgrade.
export const pinned = {
  // The statement that moves the identity of `seed` to its hybrid key under `context`.
  statement: (context: Uint8Array, seed: Uint8Array): Bytes =>
    roles().upgradeStatement(context, seed),
  // The pinned identity after `statement`, or why the statement does not move it.
  upgrade: (
    identity: Uint8Array,
    context: Uint8Array,
    statement: Uint8Array
  ): Bytes | { refused: Refusal } =>
    stepped(() => roles().pinnedUpgrade(identity, context, statement)),
  verify: (identity: Uint8Array, msg: Uint8Array, sig: Uint8Array): Check =>
    checked(roles().pinnedVerify(identity, msg, sig), sig),
  verifyCofactored: (identity: Uint8Array, msg: Uint8Array, sig: Uint8Array): Check =>
    checked(roles().pinnedVerifyCofactored(identity, msg, sig), sig),
}

export { isRefused }

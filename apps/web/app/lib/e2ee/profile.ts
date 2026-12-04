// The encryption profile's keys. Every device, account and service key is the hybrid key of a
// 32-byte seed (Ed25519 and ML-DSA-65 to sign, X-Wing to seal to), carried with its suite id; a
// group, certificate or record takes keys of that suite alone.
import { decapsulator } from '../crypto/kem'
import { classical, keyOk, signer, verify, verifyUnder } from '../crypto/sig'
import { SUITE, suiteOf } from '../crypto/suite'
import { unb64u } from './bytes'

export const KEY_SUITE = SUITE.h1

// A signature by a key of the profile's suite, with its suite id. A test holds it equal to the
// crypto module's table.
export const SIG_LEN = 3374

// A signature by the bare Ed25519 key of a device made before the profile's keys became hybrid.
const BARE_SIG_LEN = 64

// Signs `msg` with the key of `seed`; the signature starts with its suite id.
export const signWith = (seed: Uint8Array, msg: Uint8Array): Uint8Array => {
  const key = signer(KEY_SUITE, seed)
  try {
    return key.sign(msg)
  } finally {
    key.free()
  }
}

// The signature key of `seed`, with its suite id.
export const signaturePubOf = (seed: Uint8Array): Uint8Array => {
  const key = signer(KEY_SUITE, seed)
  try {
    return key.publicKey()
  } finally {
    key.free()
  }
}

// The sealing key of a 32-byte seed, with its suite id: a device's history key, or the phrase key
// a key backup is sealed to.
export const kemPubOf = (seed: Uint8Array): Uint8Array => {
  const key = decapsulator(KEY_SUITE, seed)
  try {
    return key.publicKey()
  } finally {
    key.free()
  }
}

// Whether bytes are a signature key of the profile's suite.
export const isProfileKey = (key: Uint8Array) => key[0] === KEY_SUITE && keyOk(key)

// Whether base64url text is a sealing key of the profile's suite.
export const kemKeyText = (text: string) => {
  const key = unb64u(text)
  const suite = key && key[0] === KEY_SUITE ? suiteOf(key) : null
  return !!key && !!suite && key.length === 1 + suite.encapsulationKey
}

// Whether base64url text is a signature key of the profile's suite.
export const profileKeyText = (text: string) => {
  const key = unb64u(text)
  return !!key && isProfileKey(key)
}

// Whether `sig` is a signature over `msg` by the profile key `key`.
export const verifyProfile = (key: Uint8Array, msg: Uint8Array, sig: Uint8Array) =>
  verifyUnder(KEY_SUITE, key, msg, sig).ok

// The length of a signature by a leaf key as a group's leaf map keeps it.
export const sigLenOf = (key: Uint8Array) => (key.length === 32 ? BARE_SIG_LEN : SIG_LEN)

// Whether `sig` is a leaf's signature over `msg`. A bare 32-byte key is a device's from before
// the profile's keys became hybrid, whose content stays readable where its keys are kept.
export const verifyLeaf = (key: Uint8Array, msg: Uint8Array, sig: Uint8Array) =>
  key.length === 32 ? verify(classical(key), msg, classical(sig)).ok : verifyProfile(key, msg, sig)

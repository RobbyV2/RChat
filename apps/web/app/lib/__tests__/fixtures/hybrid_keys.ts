// Hybrid signature keys for tests, in the shape the tests use: a 32-byte seed and its key.
import { signWith, signaturePubOf, verifyProfile } from '../../e2ee/profile'

export const hybrid = {
  getPublicKey: (seed: Uint8Array) => signaturePubOf(seed),
  sign: (msg: Uint8Array, seed: Uint8Array) => signWith(seed, msg),
  verify: (sig: Uint8Array, msg: Uint8Array, pub: Uint8Array) => verifyProfile(pub, msg, sig),
  keygen: () => {
    const secretKey = crypto.getRandomValues(new Uint8Array(32))
    return { secretKey, publicKey: signaturePubOf(secretKey) }
  },
}

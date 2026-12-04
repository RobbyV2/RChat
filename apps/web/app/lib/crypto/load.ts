// The crypto roles (`crates/crypto`), in their own module (`crates/crypto-wasm`) that a device
// loads when it first needs them: the WebAssembly build, or the JavaScript build of the same
// module where WebAssembly cannot run. Keys, signatures, ciphertexts and sealed bytes start with
// their suite id. A check answers zero when it holds, otherwise the code of its refusal.
import { builtModule, rulesBase } from '../perms_load'

export const CRYPTO_MODULE = 'rchat_crypto_wasm'

// What the module gives back: a fresh array over its own buffer.
export type Bytes = Uint8Array<ArrayBuffer>

// A signing key made from its seed and kept in the module.
export interface Signer {
  suite(): number
  publicKey(): Bytes
  sign(msg: Uint8Array): Bytes
  free(): void
}

// A key that opens what was encapsulated or sealed to its public half.
export interface Decapsulator {
  suite(): number
  publicKey(): Bytes
  decapsulate(ciphertext: Uint8Array): Bytes
  hpkeOpen(info: Uint8Array, aad: Uint8Array, sealed: Uint8Array): Bytes
  free(): void
}

// SHA-256 of data that arrives in parts. `finish` ends it.
export interface Sha256Stream {
  update(data: Uint8Array): void
  finish(): Bytes
}

// A step the module refuses throws an error whose message is the refusal's name.
export interface CryptoModule {
  describe(): string
  Signer: new (suite: number, seed: Uint8Array) => Signer
  keyOk(publicKey: Uint8Array): number
  verify(publicKey: Uint8Array, msg: Uint8Array, sig: Uint8Array): number
  verifyCofactored(publicKey: Uint8Array, msg: Uint8Array, sig: Uint8Array): number
  upgradeStatement(context: Uint8Array, seed: Uint8Array): Bytes
  pinnedUpgrade(pinned: Uint8Array, context: Uint8Array, statement: Uint8Array): Bytes
  pinnedVerify(pinned: Uint8Array, msg: Uint8Array, sig: Uint8Array): number
  pinnedVerifyCofactored(pinned: Uint8Array, msg: Uint8Array, sig: Uint8Array): number
  Decapsulator: {
    new (suite: number, seed: Uint8Array): Decapsulator
    ephemeral(suite: number): Decapsulator
  }
  // The 32-byte secret, then the ciphertext that carries it.
  encapsulate(publicKey: Uint8Array): Bytes
  hpkeSeal(publicKey: Uint8Array, info: Uint8Array, aad: Uint8Array, plain: Uint8Array): Bytes
  aeadSeal(
    cipher: number,
    key: Uint8Array,
    nonce: Uint8Array,
    aad: Uint8Array,
    plain: Uint8Array
  ): Bytes
  aeadOpen(
    cipher: number,
    key: Uint8Array,
    nonce: Uint8Array,
    aad: Uint8Array,
    sealed: Uint8Array
  ): Bytes
  digest(alg: number, data: Uint8Array): Bytes
  hmac(alg: number, key: Uint8Array, data: Uint8Array): Bytes
  hkdf(alg: number, ikm: Uint8Array, salt: Uint8Array, info: Uint8Array, len: number): Bytes
  hkdfExtract(alg: number, salt: Uint8Array, ikm: Uint8Array): Bytes
  hkdfExpand(alg: number, prk: Uint8Array, info: Uint8Array, len: number): Bytes
  roleSeed(seed: Uint8Array, label: string): Bytes
  argon2id(
    password: Uint8Array,
    salt: Uint8Array,
    memoryKib: number,
    passes: number,
    lanes: number,
    len: number
  ): Bytes
  randomBytes(len: number): Bytes
  Sha256: new () => Sha256Stream
}

export const cryptoModule = (from: string) => builtModule<CryptoModule>(from, CRYPTO_MODULE)

export const NO_CRYPTO = 'Not available on this device'

let mod: CryptoModule | null = null
let loading: Promise<void> | null = null

// Resolves once the roles are loaded. A failed load rejects, and a later call tries again.
export const ready = (
  load: () => Promise<CryptoModule> = cryptoModule(rulesBase())
): Promise<void> =>
  (loading ??= load().then(
    loadedModule => {
      mod = loadedModule
    },
    (e: unknown) => {
      loading = null
      throw e
    }
  ))

export const loaded = () => mod !== null

export const unload = () => {
  mod = null
  loading = null
}

// The loaded module. Every role needs it loaded first.
export const roles = (): CryptoModule => {
  if (!mod) throw new Error(NO_CRYPTO)
  return mod
}

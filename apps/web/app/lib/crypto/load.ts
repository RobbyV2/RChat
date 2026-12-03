// The crypto roles (`crates/crypto`), in their own module (`crates/crypto-wasm`) that a device
// loads when it first needs them: the WebAssembly build, or the JavaScript build of the same
// module where WebAssembly cannot run. Keys, signatures, ciphertexts and sealed bytes start with
// their suite id. A check answers zero when it holds, otherwise the code of its refusal.
import { builtModule, rulesBase } from '../perms_load'

export const CRYPTO_MODULE = 'rchat_crypto_wasm'

// A signing key made from its seed and kept in the module.
export interface Signer {
  suite(): number
  publicKey(): Uint8Array
  sign(msg: Uint8Array): Uint8Array
  free(): void
}

// A key that opens what was encapsulated or sealed to its public half.
export interface Decapsulator {
  suite(): number
  publicKey(): Uint8Array
  decapsulate(ciphertext: Uint8Array): Uint8Array
  hpkeOpen(info: Uint8Array, aad: Uint8Array, sealed: Uint8Array): Uint8Array
  free(): void
}

// SHA-256 of data that arrives in parts. `finish` ends it.
export interface Sha256Stream {
  update(data: Uint8Array): void
  finish(): Uint8Array
}

// A step the module refuses throws an error whose message is the refusal's name.
export interface CryptoModule {
  describe(): string
  Signer: new (suite: number, seed: Uint8Array) => Signer
  verify(publicKey: Uint8Array, msg: Uint8Array, sig: Uint8Array): number
  verifyCofactored(publicKey: Uint8Array, msg: Uint8Array, sig: Uint8Array): number
  upgradeStatement(context: Uint8Array, seed: Uint8Array): Uint8Array
  pinnedUpgrade(pinned: Uint8Array, context: Uint8Array, statement: Uint8Array): Uint8Array
  pinnedVerify(pinned: Uint8Array, msg: Uint8Array, sig: Uint8Array): number
  pinnedVerifyCofactored(pinned: Uint8Array, msg: Uint8Array, sig: Uint8Array): number
  Decapsulator: {
    new (suite: number, seed: Uint8Array): Decapsulator
    ephemeral(suite: number): Decapsulator
  }
  // The 32-byte secret, then the ciphertext that carries it.
  encapsulate(publicKey: Uint8Array): Uint8Array
  hpkeSeal(publicKey: Uint8Array, info: Uint8Array, aad: Uint8Array, plain: Uint8Array): Uint8Array
  aeadSeal(
    cipher: number,
    key: Uint8Array,
    nonce: Uint8Array,
    aad: Uint8Array,
    plain: Uint8Array
  ): Uint8Array
  aeadOpen(
    cipher: number,
    key: Uint8Array,
    nonce: Uint8Array,
    aad: Uint8Array,
    sealed: Uint8Array
  ): Uint8Array
  digest(alg: number, data: Uint8Array): Uint8Array
  hmac(alg: number, key: Uint8Array, data: Uint8Array): Uint8Array
  hkdf(alg: number, ikm: Uint8Array, salt: Uint8Array, info: Uint8Array, len: number): Uint8Array
  hkdfExtract(alg: number, salt: Uint8Array, ikm: Uint8Array): Uint8Array
  hkdfExpand(alg: number, prk: Uint8Array, info: Uint8Array, len: number): Uint8Array
  roleSeed(seed: Uint8Array, label: string): Uint8Array
  argon2id(
    password: Uint8Array,
    salt: Uint8Array,
    memoryKib: number,
    passes: number,
    lanes: number,
    len: number
  ): Uint8Array
  randomBytes(len: number): Uint8Array
  Sha256: new () => Sha256Stream
}

export const cryptoModule = (from: string) => builtModule<CryptoModule>(from, CRYPTO_MODULE)

let loading: Promise<CryptoModule> | null = null

// The module, loaded once. A failed load rejects, and a later call tries again.
export const loadCrypto = (
  load: () => Promise<CryptoModule> = cryptoModule(rulesBase())
): Promise<CryptoModule> =>
  (loading ??= load().catch((e: unknown) => {
    loading = null
    throw e
  }))

export const unloadCrypto = () => {
  loading = null
}

// The crypto roles as versioned points for package code: features, apps and plugins call a
// point by name with plain values and get plain values back. Secret keys stay in the caller's
// key store and are named by handle. Public keys, signatures, ciphertexts and sealed bytes
// start with their suite id.
import { open as aeadOpen, seal as aeadSeal } from './aead'
import { digest } from './hash'
import { hkdf } from './kdf'
import { decapsulate, encapsulate, hpkeOpen, hpkeSeal } from './kem'
import type { KeyStore } from './keystore'
import { roles } from './load'
import { verify } from './sig'
import {
  AEAD,
  HASH,
  NONCE_LEN,
  SUITE,
  isRefused,
  type HashName,
  type Refusal,
  type SuiteId,
} from './suite'

export const CRYPTO_POINTS = [
  'wasm.crypto.random@1',
  'wasm.crypto.hash@1',
  'wasm.crypto.kdf@1',
  'wasm.crypto.sign_generate@1',
  'wasm.crypto.sign@1',
  'wasm.crypto.verify@1',
  'wasm.crypto.kem_generate@1',
  'wasm.crypto.kem_encapsulate@1',
  'wasm.crypto.kem_decapsulate@1',
  'wasm.crypto.hpke_seal@1',
  'wasm.crypto.hpke_open@1',
  'wasm.crypto.seal@1',
  'wasm.crypto.open@1',
  'wasm.crypto.forget@1',
] as const
export type CryptoPoint = (typeof CRYPTO_POINTS)[number]

// The permission a package needs for the points.
export const CRYPTO_PERMISSION = 'hook:wasm'

export type ToolkitRefusal = Refusal | 'unknown-point' | 'bad-input' | 'no-key' | 'full'
export type ToolkitResult =
  { ok: true; value: Record<string, unknown> } | { ok: false; reason: { kind: ToolkitRefusal } }

// The most bytes one input may hold, and the most a point gives out as randomness or key.
export const TOOLKIT_LIMITS = { input: 1 << 20, random: 1024, derived: 64 } as const

const NONE = new Uint8Array(0)

const no = (kind: ToolkitRefusal): ToolkitResult => ({ ok: false, reason: { kind } })
const yes = (value: Record<string, unknown>): ToolkitResult => ({ ok: true, value })
const out = (key: string, bytes: Uint8Array | { refused: Refusal }): ToolkitResult =>
  isRefused(bytes) ? no(bytes.refused) : yes({ [key]: bytes })

const bytes = (x: unknown): Uint8Array | null =>
  x instanceof Uint8Array && x.length <= TOOLKIT_LIMITS.input ? x : null
// A field a caller may leave out.
const optional = (x: unknown): Uint8Array | null => (x === undefined ? NONE : bytes(x))
const suite = (x: unknown): SuiteId | null =>
  x === undefined ? SUITE.h1 : x === SUITE.h1 || x === SUITE.c1 ? x : null
const hashName = (x: unknown): HashName | null =>
  typeof x === 'string' && Object.hasOwn(HASH, x) ? (x as HashName) : null
const length = (x: unknown, max: number): number | null =>
  typeof x === 'number' && Number.isInteger(x) && x >= 1 && x <= max ? x : null

type Input = Record<string, unknown>
type Point = (store: KeyStore, input: Input) => ToolkitResult

const held = (store: KeyStore, hold: () => string): ToolkitResult => {
  if (store.size() >= store.max) return no('full')
  return yes({ key: hold() })
}

const POINTS: Record<CryptoPoint, Point> = {
  'wasm.crypto.random@1': (_, input) => {
    const len = length(input.len, TOOLKIT_LIMITS.random)
    return len === null ? no('bad-input') : yes({ bytes: roles().randomBytes(len) })
  },
  'wasm.crypto.hash@1': (_, input) => {
    const [alg, data] = [hashName(input.alg), bytes(input.data)]
    return alg && data ? yes({ digest: digest(alg, data) }) : no('bad-input')
  },
  // From bytes the caller holds: derived bytes. From a held secret: a new held secret.
  'wasm.crypto.kdf@1': (store, input) => {
    const alg = hashName(input.alg ?? 'sha512')
    const [salt, info] = [optional(input.salt), optional(input.info)]
    if (!alg || !salt || !info) return no('bad-input')
    if (input.key !== undefined) {
      const secret = store.get(input.key, 'secret')
      if (!secret) return no('no-key')
      return held(store, () => store.hold(hkdf(alg, secret.bytes, salt, info, 32)))
    }
    const [ikm, len] = [bytes(input.ikm), length(input.len, TOOLKIT_LIMITS.derived)]
    return ikm && len !== null ? yes({ bytes: hkdf(alg, ikm, salt, info, len) }) : no('bad-input')
  },
  'wasm.crypto.sign_generate@1': (store, input) => generate(store, 'sign', input),
  'wasm.crypto.sign@1': (store, input) => {
    const msg = bytes(input.msg)
    if (!msg) return no('bad-input')
    const key = store.get(input.key, 'sign')
    return key ? yes({ sig: key.key.sign(msg) }) : no('no-key')
  },
  'wasm.crypto.verify@1': (_, input) => {
    const [publicKey, msg, sig] = [bytes(input.public), bytes(input.msg), bytes(input.sig)]
    if (!publicKey || !msg || !sig) return no('bad-input')
    const check = verify(publicKey, msg, sig)
    return check.ok ? yes({ suite: check.verified.suite }) : no(check.reason)
  },
  'wasm.crypto.kem_generate@1': (store, input) => generate(store, 'kem', input),
  // The ciphertext for the key's holder, and the shared secret as a held secret.
  'wasm.crypto.kem_encapsulate@1': (store, input) => {
    const publicKey = bytes(input.public)
    if (!publicKey) return no('bad-input')
    if (store.size() >= store.max) return no('full')
    const sent = encapsulate(publicKey)
    if (isRefused(sent)) return no(sent.refused)
    const key = store.hold(sent.secret)
    sent.secret.fill(0)
    return yes({ ciphertext: sent.ciphertext, key })
  },
  'wasm.crypto.kem_decapsulate@1': (store, input) => {
    const ciphertext = bytes(input.ciphertext)
    if (!ciphertext) return no('bad-input')
    const key = store.get(input.key, 'kem')
    if (!key) return no('no-key')
    if (store.size() >= store.max) return no('full')
    const secret = decapsulate(key.key, ciphertext)
    if (isRefused(secret)) return no(secret.refused)
    const handle = store.hold(secret)
    secret.fill(0)
    return yes({ key: handle })
  },
  'wasm.crypto.hpke_seal@1': (_, input) => {
    const [publicKey, plain] = [bytes(input.public), bytes(input.plain)]
    const [info, aad] = [optional(input.info), optional(input.aad)]
    return publicKey && plain && info && aad
      ? out('sealed', hpkeSeal(publicKey, info, aad, plain))
      : no('bad-input')
  },
  'wasm.crypto.hpke_open@1': (store, input) => {
    const sealed = bytes(input.sealed)
    const [info, aad] = [optional(input.info), optional(input.aad)]
    if (!sealed || !info || !aad) return no('bad-input')
    const key = store.get(input.key, 'kem')
    return key ? out('plain', hpkeOpen(key.key, info, aad, sealed)) : no('no-key')
  },
  // Sealed bytes are the cipher's id, a fresh nonce, then the ciphertext.
  'wasm.crypto.seal@1': (store, input) => {
    const [plain, aad] = [bytes(input.plain), optional(input.aad)]
    if (!plain || !aad) return no('bad-input')
    const key = store.get(input.key, 'secret')
    if (!key || key.bytes.length !== 32) return no('no-key')
    const nonce = roles().randomBytes(NONCE_LEN.xchacha20poly1305)
    const body = aeadSeal('xchacha20poly1305', key.bytes, nonce, aad, plain)
    const sealed = new Uint8Array(1 + nonce.length + body.length)
    sealed[0] = AEAD.xchacha20poly1305
    sealed.set(nonce, 1)
    sealed.set(body, 1 + nonce.length)
    return yes({ sealed })
  },
  'wasm.crypto.open@1': (store, input) => {
    const [sealed, aad] = [bytes(input.sealed), optional(input.aad)]
    if (!sealed || !aad) return no('bad-input')
    const key = store.get(input.key, 'secret')
    if (!key || key.bytes.length !== 32) return no('no-key')
    const start = 1 + NONCE_LEN.xchacha20poly1305
    if (sealed[0] !== AEAD.xchacha20poly1305) return no('unsupported')
    if (sealed.length < start) return no('malformed')
    const plain = aeadOpen(
      'xchacha20poly1305',
      key.bytes,
      sealed.subarray(1, start),
      aad,
      sealed.subarray(start)
    )
    return plain ? yes({ plain }) : no('invalid')
  },
  'wasm.crypto.forget@1': (store, input) => yes({ forgotten: store.forget(input.key) }),
}

function generate(store: KeyStore, kind: 'sign' | 'kem', input: Input): ToolkitResult {
  const chosen = suite(input.suite)
  if (chosen === null) return no('bad-input')
  if (store.size() >= store.max) return no('full')
  const { handle, publicKey } = store.generate(kind, chosen)
  return yes({ key: handle, public: publicKey })
}

const isPoint = (name: string): name is CryptoPoint => Object.hasOwn(POINTS, name)

// The points over one package's key store. The crypto module must be loaded (`ready`).
export const toolkit = (store: KeyStore) => ({
  points: CRYPTO_POINTS,
  call(point: string, input: unknown): ToolkitResult {
    if (!isPoint(point)) return no('unknown-point')
    if (typeof input !== 'object' || input === null || Array.isArray(input)) return no('bad-input')
    return POINTS[point](store, input as Input)
  },
})

export type Toolkit = ReturnType<typeof toolkit>

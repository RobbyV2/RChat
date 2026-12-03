// The suites, and the ids the crypto module gives its hashes, ciphers and refusals. The table
// itself is the module's (`describe`); the ids here are held equal to it by a test.
import { arr, bool, int, obj, parseJson, record, str, type Infer } from '../schema'
import { roles } from './load'

export const SUITE = { c1: 1, h1: 2 } as const
export type SuiteName = keyof typeof SUITE
export type SuiteId = (typeof SUITE)[SuiteName]

export const HASH = { sha256: 1, sha384: 2, sha512: 3 } as const
export type HashName = keyof typeof HASH

export const AEAD = { aes256gcm: 1, xchacha20poly1305: 2 } as const
export type AeadName = keyof typeof AEAD
export const NONCE_LEN: Record<AeadName, number> = { aes256gcm: 12, xchacha20poly1305: 24 }

// Why a step was refused, at the index of its code less one.
export const REFUSALS = [
  'unknown-suite',
  'malformed',
  'unsupported',
  'invalid',
  'downgrade',
  'length',
  'random',
] as const
export type Refusal = (typeof REFUSALS)[number]

const suiteInfo = obj({
  id: int(),
  name: str(),
  rank: int(),
  writes: bool,
  constrained: bool,
  hpke: bool,
  aead: int(),
  hash: int(),
  kdf: int(),
  verifyingKey: int(),
  signature: int(),
  encapsulationKey: int(),
  ciphertext: int(),
})
export type SuiteInfo = Infer<typeof suiteInfo>

const describedSchema = obj({
  version: str(),
  default: int(),
  suites: arr(suiteInfo),
  hashes: record(int()),
  aeads: record(int()),
  refusals: arr(str()),
})
export type Described = Infer<typeof describedSchema>

let table: Described | null = null

// The module's own table, read once.
export const described = (): Described => {
  if (table) return table
  const read = parseJson(roles().describe(), describedSchema)
  if (!read.ok) throw new Error('malformed')
  table = read.value
  return table
}

export const forgetDescribed = () => {
  table = null
}

// The suite a key, signature, ciphertext or sealed blob says it is, when this build knows it.
export const suiteOf = (bytes: Uint8Array): SuiteInfo | null =>
  described().suites.find(s => s.id === bytes[0]) ?? null

// The refusal a module error carries, when it is one.
export const refusalOf = (e: unknown): Refusal | null => {
  const text = e instanceof Error ? e.message : ''
  return (REFUSALS as readonly string[]).includes(text) ? (text as Refusal) : null
}

// Runs a step of the module: its value, or the refusal it threw. Anything else is thrown on.
export const stepped = <T>(step: () => T): T | { refused: Refusal } => {
  try {
    return step()
  } catch (e) {
    const refused = refusalOf(e)
    if (!refused) throw e
    return { refused }
  }
}

export const isRefused = (x: unknown): x is { refused: Refusal } =>
  typeof x === 'object' && x !== null && 'refused' in x

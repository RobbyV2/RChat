import { fromBase64Url, toBase64Url } from '../bytes'
import { sharedRules } from '../perms'
import { anything, parseJson } from '../schema'

// Canonical JSON, the RFC 8785 (JCS) subset every signed P2P record is hashed and signed over:
// keys sorted by UTF-16 code units, no whitespace, JSON.stringify string escaping, integers only
// (within +-(2^53 - 1)). Floats, -0, non-finite numbers, undefined and strings that are not NFC
// are refused, so two clients can never disagree about the bytes of a record. The shared rules
// module writes it.

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json }

export class CanonicalError extends Error {}

const fail = (why: string): never => {
  throw new CanonicalError(why)
}

// What canonical JSON refuses, written as a value it refuses too: a fraction.
const REFUSED = '1.5'

// A value as JSON text for the shared modules. JSON parts are written as JSON.stringify writes
// them; -0 is written as itself, and what JSON cannot hold (undefined, a non-finite number, a
// string with a lone surrogate, a typed array or other class instance, a function) as a value
// canonical JSON refuses. So a record holding one is refused where it is checked, and the rest
// of the value is read as it is.
export const jsonText = (value: unknown): string => {
  switch (typeof value) {
    case 'boolean':
      return value ? 'true' : 'false'
    case 'number':
      if (Object.is(value, -0)) return '-0'
      return Number.isFinite(value) ? JSON.stringify(value) : REFUSED
    case 'string':
      return value.isWellFormed() ? JSON.stringify(value) : REFUSED
    case 'object': {
      if (value === null) return 'null'
      if (Array.isArray(value)) return `[${value.map(jsonText).join(',')}]`
      if (Object.getPrototypeOf(value) !== Object.prototype) return REFUSED
      const rec = value as Record<string, unknown>
      const fields = Object.keys(rec).map(k =>
        k.isWellFormed() ? `${JSON.stringify(k)}:${jsonText(rec[k])}` : `"":${REFUSED}`
      )
      return `{${fields.join(',')}}`
    }
    default:
      return REFUSED
  }
}

const fallbackCanonical = (value: unknown): string => {
  if (
    value === null ||
    typeof value === 'boolean' ||
    typeof value === 'number' ||
    typeof value === 'string'
  ) {
    const text = jsonText(value)
    if (text === REFUSED) fail('not canonical')
    return text
  }
  if (Array.isArray(value)) return `[${value.map(fallbackCanonical).join(',')}]`
  if (typeof value === 'object' && Object.getPrototypeOf(value) === Object.prototype) {
    const record = value as Record<string, unknown>
    return `{${Object.keys(record)
      .sort()
      .map(key => `${JSON.stringify(key)}:${fallbackCanonical(record[key])}`)
      .join(',')}}`
  }
  return fail('not canonical')
}

export const canonical = (value: unknown): string => {
  try {
    return sharedRules().canonical_json(jsonText(value)) ?? fail('not canonical')
  } catch (error) {
    if (error instanceof Error && error.message === 'permission rules are not loaded')
      return fallbackCanonical(value)
    throw error
  }
}

const enc = new TextEncoder()
const dec = new TextDecoder('utf-8', { fatal: true })

export const utf8 = (s: string) => enc.encode(s)

export const fromUtf8 = (b: Uint8Array) => dec.decode(b)

export const canonicalBytes = (value: unknown) => utf8(canonical(value))

// Parses text that must already be canonical: whitespace, unsorted or duplicate keys, floats and
// non-NFC strings all fail, because re-encoding would not give the same text back.
export const parseCanonical = (text: string): Json => {
  const read = parseJson(text, anything)
  if (!read.ok) return fail('not JSON')
  const v = read.value
  if (canonical(v) !== text) fail('not canonical')
  return v as Json
}

export const parseCanonicalBytes = (b: Uint8Array): Json => {
  let text: string
  try {
    text = fromUtf8(b)
  } catch {
    return fail('not UTF-8')
  }
  return parseCanonical(text)
}

export const b64u = (b: Uint8Array) => toBase64Url(b)

const B64U = /^[A-Za-z0-9_-]*$/

// Strict: only the URL alphabet, no padding, and the text must be the one encoding of its bytes.
export const fromB64u = (text: string): Uint8Array => {
  if (typeof text !== 'string' || !B64U.test(text) || text.length % 4 === 1) fail('not base64url')
  let out: Uint8Array
  try {
    out = fromBase64Url(text)
  } catch {
    return fail('not base64url')
  }
  if (toBase64Url(out) !== text) fail('not canonical base64url')
  return out
}

// A safe integer of at least `min`.
export const isInt = (x: unknown, min = 0): x is number =>
  Number.isSafeInteger(x) && (x as number) >= min

// A b64u string of exactly `len` bytes, or null.
export const bytesOf = (text: unknown, len: number): Uint8Array | null => {
  if (typeof text !== 'string') return null
  try {
    const b = fromB64u(text)
    return b.length === len ? b : null
  } catch {
    return null
  }
}

export const nfc = (s: string) => s.normalize('NFC')

export const concat = (...parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0))
  let at = 0
  for (const p of parts) {
    out.set(p, at)
    at += p.length
  }
  return out
}

export const equalBytes = (a: Uint8Array, b: Uint8Array) => {
  if (a.length !== b.length) return false
  let d = 0
  for (let i = 0; i < a.length; i += 1) d |= a[i] ^ b[i]
  return d === 0
}

export const randomBytes = (n: number) => {
  const b = new Uint8Array(n)
  crypto.getRandomValues(b)
  return b
}

// Forward compatibility (constraints): a parser checks the keys it knows and ignores the rest, so
// fields a newer peer adds never make a frame, event or card invalid.
export const hasKeys = (x: Record<string, unknown>, keys: readonly string[]) =>
  keys.every(k => k in x)

// Only the known keys of `x` that are present, for parsers that hand on a cleaned copy.
export const pickKeys = <T>(x: Record<string, unknown>, keys: readonly string[]): T =>
  Object.fromEntries(keys.filter(k => x[k] !== undefined).map(k => [k, x[k]])) as T

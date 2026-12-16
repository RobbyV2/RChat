import { answer, core } from './core_load'
import { LOCAL, type Local } from './limits'
import { groupsOf } from '../safety_number'
import { NONCE_LEN } from './acl/rules'

// Safety numbers (Signal's construction): per identity, SHA-512 over the version, the key and a
// fixed label, then the shared rounds; the pair's number is both halves sorted by key. Both
// sides compute the same number.

const cache = new Map<string, string>()

// Safety halves computed, cleared past `max` (limits.ts `misc.safetyCache`).
const halfOf = (ik: string, max: number) => {
  const hit = cache.get(ik)
  if (hit) return hit
  const d = core().safetyHalf(ik)
  if (cache.size > max) cache.clear()
  cache.set(ik, d)
  return d
}

type Cache = Pick<Local['misc'], 'safetyCache'>

export const safetyDigits = (a: string, b: string, lim: Cache = LOCAL.misc) => {
  const [x, y] = a < b ? [a, b] : [b, a]
  return halfOf(x, lim.safetyCache) + halfOf(y, lim.safetyCache)
}

export const safetyGroups = (a: string, b: string, lim: Cache = LOCAL.misc) =>
  groupsOf(safetyDigits(a, b, lim))

// ----- QR verification -----

export const VERIFY_PREFIX = 'rcv1.'

export interface VerifyPayload {
  // The identity showing the code, the one it expects to scan it, and a one-time nonce.
  a: string
  b: string
  n: string
}

export const verifyCode = (mine: string, theirs: string, nonce: Uint8Array) => {
  const code = core().verifyCode(mine, theirs, nonce)
  if (code === undefined) throw new Error('not canonical')
  return code
}

export const parseVerifyCode = (text: string): VerifyPayload | null => {
  const read = core().parseVerifyCode(text)
  return read === undefined ? null : answer(read)
}

export type VerifyCheck = 'ok' | 'not_them' | 'not_me' | 'bad'

// Run by the scanner: the code must come from the contact being verified and name us.
export const checkVerifyCode = (text: string, me: string, them: string): VerifyCheck => {
  const p = parseVerifyCode(text)
  if (!p) return 'bad'
  if (p.a !== them) return 'not_them'
  if (p.b !== me) return 'not_me'
  return 'ok'
}

export const verifyCheckText = (c: VerifyCheck) =>
  c === 'ok'
    ? 'Verified'
    : c === 'not_them'
      ? "That code belongs to someone else. Don't mark this contact as verified."
      : c === 'not_me'
        ? 'That code was made for someone else.'
        : "That isn't a verification code"

export const NONCE_BYTES = NONCE_LEN

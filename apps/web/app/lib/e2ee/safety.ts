// Verifying another account's encryption key: its fingerprint, the pair's safety number and the
// code one side shows for the other to scan.
import { sha256 } from '../crypto/hash'
import { b64u, cat, lp, u16, unb64u, utf8 } from './bytes'
import { fingerprint as rounds, groupsOf } from '../safety_number'

export interface Party {
  username: string
  aek: Uint8Array
}

// 30 digits: `0x0000 || aek || lowercase username`, then the shared rounds over `aek`.
export const fingerprint = (aek: Uint8Array, username: string) =>
  rounds(cat(u16(0), aek, utf8(username.toLowerCase())), aek)

// The fingerprint of the account whose lowercase username sorts first, then the other's.
export const safetyNumber = (a: Party, b: Party) => {
  const [x, y] = a.username.toLowerCase() <= b.username.toLowerCase() ? [a, b] : [b, a]
  return groupsOf(fingerprint(x.aek, x.username) + fingerprint(y.aek, y.username))
}

const PREFIX = 'rchat-verify:2:'

// What the code names an account key by, as the key is too long for one: SHA-256 over
// `lp("rchat verify key v1") || lp(aek)`.
const named = (aek: Uint8Array) => sha256(cat(lp('rchat verify key v1'), lp(aek)))

export const verifyQr = (me: Party, them: Party) =>
  `${PREFIX}${me.username.toLowerCase()}:${b64u(named(me.aek))}:${them.username.toLowerCase()}:${b64u(named(them.aek))}`

const same = (a: Uint8Array, b: Uint8Array) =>
  a.length === b.length && a.every((x, i) => x === b[i])

// What scanning `text`, shown by `them`, says: both pairs as this side sees them, or not. Null
// when it isn't a verification code.
export const checkVerifyQr = (
  text: string,
  me: Party,
  them: Party
): 'match' | 'mismatch' | null => {
  const t = text.trim()
  if (!t.startsWith(PREFIX) || t.length > 400) return null
  const parts = t.slice(PREFIX.length).split(':')
  if (parts.length !== 4) return null
  const [shownUser, shownKey, seenUser, seenKey] = parts
  const shown = unb64u(shownKey)
  const seen = unb64u(seenKey)
  if (!shown || !seen || shown.length !== 32 || seen.length !== 32) return null
  const ok =
    shownUser === them.username.toLowerCase() &&
    same(shown, named(them.aek)) &&
    seenUser === me.username.toLowerCase() &&
    same(seen, named(me.aek))
  return ok ? 'match' : 'mismatch'
}

export const MISMATCH_TEXT =
  "These codes don't match. Don't trust this conversation until you check in person."

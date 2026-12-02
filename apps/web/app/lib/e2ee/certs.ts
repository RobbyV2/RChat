// The byte formats of identities, group bindings and the records an account or device signs.

import { sha256 } from '@noble/hashes/sha2.js'
import { b64u, cat, hex, lp, u32, u64, u8, unb64u, unhex, utf8 } from './bytes'

// Who holds a leaf: an account's device, a guest, or the compliance member.
export type Kind = 'd' | 'g' | 'c'

const KIND_BYTE: Record<Kind, number> = { d: 1, g: 2, c: 3 }

export interface Identity {
  kind: Kind
  username: string
  deviceId: string
}

// The username of guests and of the compliance member.
export const NO_USERNAME = '-'

const DEVICE_ID = /^[0-9a-f]{32}$/
// Printable ASCII without uppercase letters or the separator.
const USERNAME = /^[!-@[-{}~]+$/

const decoder = new TextDecoder('utf-8', { fatal: true })

const isKind = (k: string): k is Kind => k === 'd' || k === 'g' || k === 'c'

// Reads `rchat1|<kind>|<username>|<device id>`; null when it names nobody.
export const parseIdentity = (b: Uint8Array): Identity | null => {
  let text: string
  try {
    text = decoder.decode(b)
  } catch {
    return null
  }
  const parts = text.split('|')
  if (parts.length !== 4) return null
  const [tag, kind, username, deviceId] = parts
  if (tag !== 'rchat1' || !isKind(kind) || !DEVICE_ID.test(deviceId)) return null
  const named =
    kind === 'd' ? USERNAME.test(username) && username !== NO_USERNAME : username === NO_USERNAME
  return named ? { kind, username, deviceId } : null
}

export const identityBytes = (id: Identity) =>
  utf8(`rchat1|${id.kind}|${id.username}|${id.deviceId}`)

// What a group is bound to, carried in its context. `spaceId` is hex; `complianceKey` is
// base64url, empty without compliance.
export interface RChatGroupFields {
  instance: string
  audience: 1 | 2 | 3
  spaceId: string
  generation: number
  compliance: boolean
  public: boolean
  complianceKey: string
}

// A byte string behind its variable-size length.
const opaque = (b: Uint8Array) => {
  const n = b.length
  if (n < 0x40) return cat(u8(n), b)
  if (n < 0x4000) return cat(new Uint8Array([0x40 | (n >> 8), n & 255]), b)
  return cat(u32(0x80000000 + n), b)
}

export const encodeRChatGroup = (g: RChatGroupFields) => {
  const space = unhex(g.spaceId)
  const key = unb64u(g.complianceKey)
  if (!space || !key) throw new RangeError('Invalid group binding')
  return cat(
    u8(1),
    opaque(utf8(g.instance)),
    u8(g.audience),
    opaque(space),
    u32(g.generation),
    u8(g.compliance ? 1 : 0),
    u8(g.public ? 1 : 0),
    opaque(key)
  )
}

const HOST = /^[!-@[-~]+$/

export const decodeRChatGroup = (b: Uint8Array): RChatGroupFields | null => {
  let at = 0
  const take = (n: number) => {
    if (at + n > b.length) return null
    at += n
    return b.subarray(at - n, at)
  }
  const byte = () => take(1)?.[0] ?? null
  // The length must be written in as few bytes as hold it.
  const read = () => {
    const first = byte()
    if (first === null) return null
    const more = first >> 6
    if (more === 3) return null
    let n = first & 63
    for (const x of take(more === 2 ? 3 : more) ?? [NaN]) n = n * 256 + x
    if (Number.isNaN(n) || (more === 1 && n < 0x40) || (more === 2 && n < 0x4000)) return null
    return take(n)
  }
  const flag = () => {
    const x = byte()
    return x === 0 ? false : x === 1 ? true : null
  }
  if (byte() !== 1) return null
  const host = read()
  const audience = byte()
  const space = read()
  const generation = take(4)
  const compliance = flag()
  const open = flag()
  const key = read()
  if (!host || !space || !generation || compliance === null || open === null || !key) return null
  if (at !== b.length || space.length !== 16 || key.length !== (compliance ? 32 : 0)) return null
  if (audience !== 1 && audience !== 2 && audience !== 3) return null
  let instance: string
  try {
    instance = decoder.decode(host)
  } catch {
    return null
  }
  if (!HOST.test(instance)) return null
  return {
    instance,
    audience,
    spaceId: hex(space),
    generation: new DataView(generation.buffer, generation.byteOffset, 4).getUint32(0),
    compliance,
    public: open,
    complianceKey: b64u(key),
  }
}

// The hash naming a set of usernames, given sorted and lowercase.
export const viewsetHash = (sortedLowercase: readonly string[]) =>
  hex(sha256(cat(lp('rchat viewset v1'), ...sortedLowercase.map(name => lp(name)))))

const key32 = (k: Uint8Array) => {
  if (k.length !== 32) throw new RangeError('Invalid key')
  return k
}

// What an account identity key signs to certify a device's keys.
export const certBytes = (
  kind: Kind,
  username: string,
  deviceId: string,
  signaturePub: Uint8Array,
  historyPub: Uint8Array,
  issuedAt: number | bigint,
  identitySeq: number
) =>
  cat(
    lp('rchat device cert v1'),
    u8(KIND_BYTE[kind]),
    lp(username),
    lp(deviceId),
    key32(signaturePub),
    key32(historyPub),
    u64(issuedAt),
    u32(identitySeq)
  )

// What an account identity key signs as the account's record.
export const accountBytes = (username: string, approvedOnly: boolean, at: number | bigint) =>
  cat(lp('rchat account v1'), lp(username), u8(approvedOnly ? 1 : 0), u64(at))

// What an account identity key signs to revoke a device.
export const revokeBytes = (username: string, deviceId: string, at: number | bigint) =>
  cat(lp('rchat device revoke v1'), lp(username), lp(deviceId), u64(at))

// What the old account identity key signs to hand over to a new one.
export const rotateBytes = (
  username: string,
  oldPub: Uint8Array,
  newPub: Uint8Array,
  newSeq: number
) => cat(lp('rchat identity rotate v1'), lp(username), key32(oldPub), key32(newPub), u32(newSeq))

// What a device signs to bind a session to itself.
export const bindBytes = (username: string, deviceId: string, nonce: string) =>
  cat(lp('rchat device bind v1'), lp(username), lp(deviceId), lp(nonce))

// What a device signs to name the device that replaces it.
export const replaceBytes = (username: string, oldId: string, newId: string) =>
  cat(lp('rchat device replace v1'), lp(username), lp(oldId), lp(newId))
